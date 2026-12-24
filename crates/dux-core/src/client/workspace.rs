//! `dux projects`, `agents`, `agents tabs`, `agents prs`, `projects worktrees` and
//! `terminals`: the resources kept in `sessions.sqlite3` and the running
//! engine, so every one of them goes through a running dux.
//!
//! A read builds its list from the API's own reads, in their order. A change
//! is planned first (the resource it names is looked up, and the question to
//! ask is worded), then asked about by the caller, then sent and waited for
//! by [`perform`].

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::connect::Client;
use super::output::{self, Listing, Row, Shape};
use super::transport::Method;
use super::wait::{self, OperationRecord, RecordState, segment};
use super::{CliError, Exit};
use crate::answer::Reason;
use crate::flat_list::{AgentRowFacts, FlatRow, TerminalRowFacts};
use crate::model::{
    AgentSession, AgentWorkspace, BranchProvenance, ExternalWorkspace, FolderWorkspace,
    ManagedWorkspace, ProviderKind, SessionStatus,
};
use crate::pr_reference::TypedReference;
use crate::prose::Prose;
use crate::status_text::ReviewCopyOutlook;

mod project_env;
pub(crate) use project_env::check_project_env_var;
pub use project_env::{ProjectVariable, project_env_ls, project_env_rm, project_env_variable};
mod worktree_removal;
pub use worktree_removal::{
    BranchOnRemoval, LeftoverBranches, LeftoverRemoval, WorktreeRemoval, leftovers_ls,
    leftovers_rm, perform_leftover_removal, perform_worktree_removal, worktrees_rm,
};

#[derive(Clone, Debug, Deserialize)]
struct Project {
    id: String,
    name: String,
    path: String,
    #[serde(default)]
    current_branch: String,
    #[serde(default)]
    branch_status: String,
    #[serde(default)]
    leading_branch: Option<String>,
    #[serde(default)]
    default_provider: String,
    #[serde(default)]
    explicit_default_provider: Option<String>,
    #[serde(default)]
    auto_reopen_agents: Option<bool>,
    #[serde(default)]
    startup_command: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    path_missing: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Workspace {
    Managed {
        project_id: String,
        branch_name: String,
        worktree_path: String,
        /// The path shortened against the server's home directory, as the
        /// screens show it.
        #[serde(default)]
        worktree_label: Option<String>,
        /// What recreating the gone worktree would restart; absent while it is there.
        #[serde(default)]
        recreate: Option<RecreateOffer>,
        /// Why dux offers no recreate for the gone worktree; absent otherwise.
        #[serde(default)]
        recreate_refused: Option<String>,
    },
    Folder {
        folder_path: String,
        folder_label: String,
        /// Whether dux created the folder, which a delete that asks nobody
        /// then deletes. Absent from a dux that predates it.
        #[serde(default)]
        created_by_dux: bool,
    },
    /// A worktree of a project that the person made, which dux never deletes,
    /// nor its branch.
    External {
        project_id: String,
        branch_name: String,
        worktree_path: String,
        /// The path shortened against the server's home directory.
        worktree_label: String,
    },
}

impl Workspace {
    /// Whether dux manages the workspace, as a worktree it made for a project.
    fn is_managed(&self) -> bool {
        match self {
            Self::Managed { .. } => true,
            Self::Folder { .. } | Self::External { .. } => false,
        }
    }

    /// Whether the workspace is a worktree of `project_id`, made by dux or by
    /// the person; a standalone folder belongs to no project, whatever its path.
    fn belongs_to_project(&self, project_id: &str) -> bool {
        match self {
            Self::Managed {
                project_id: owned, ..
            }
            | Self::External {
                project_id: owned, ..
            } => owned == project_id,
            Self::Folder { .. } => false,
        }
    }

    /// The kind as `dux agents ls` and `show` print it.
    fn kind_shown(&self) -> &'static str {
        match self {
            Self::Managed { .. } => "worktree",
            Self::Folder { .. } => "folder",
            Self::External { .. } => "external worktree",
        }
    }

    /// Who made the standalone folder, or `None` for a project's worktree.
    fn folder_made_by(&self) -> Option<crate::engine::FolderMadeBy> {
        match self {
            Self::Managed { .. } | Self::External { .. } => None,
            Self::Folder { created_by_dux, .. } => Some(if *created_by_dux {
                crate::engine::FolderMadeBy::Dux
            } else {
                crate::engine::FolderMadeBy::User
            }),
        }
    }
}

/// What the dux found when it looked at a managed agent's folder.
#[derive(Deserialize)]
struct WorkingCopyLook {
    missing: bool,
}

/// The recreate confirmation's offer for an agent whose worktree is gone.
#[derive(Clone, Debug, Default, Deserialize)]
struct RecreateOffer {
    /// The providers of the running tabs a recreate would stop and start again.
    #[serde(default)]
    restart_offer: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct Pr {
    number: u64,
    state: String,
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    owner_repo: String,
    #[serde(default)]
    own_repo: bool,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    found: bool,
    #[serde(default)]
    attached: bool,
    #[serde(default)]
    hidden_reason: Option<crate::viewmodel::PrHiddenReason>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

impl Pr {
    /// How the lists name it: `#418` in the agent's own repository,
    /// `acme/infra#77` in any other.
    fn label(&self) -> String {
        if self.own_repo {
            format!("#{}", self.number)
        } else {
            format!("{}#{}", self.owner_repo, self.number)
        }
    }

    /// The branch of the agent's own repository it merges from, once GitHub
    /// has said; another repository's branch is none of the agent's.
    fn branch(&self) -> Option<&str> {
        self.head_branch.as_deref().filter(|_| self.own_repo)
    }

    /// Whether dux found it, the user attached it, or both.
    fn source(&self) -> &'static str {
        match (self.found, self.attached) {
            (true, true) => "found+attached",
            (false, true) => "attached",
            _ => "found",
        }
    }

    /// The one line `dux agents show` and `ls --format json` name the shown
    /// pull request with.
    fn shown_line(&self) -> String {
        format!("#{} {} {}", self.number, self.state, self.url)
    }

    /// One entry of `dux agents show`'s lists: name, state, source and link; an attached pull
    /// request reads `attached`, not its head branch, as on the web and in the terminal.
    fn list_line(&self) -> String {
        let from = self
            .branch()
            .filter(|_| self.found)
            .or_else(|| self.attached.then_some("attached"));
        match from {
            Some(from) => format!("{} {} {from} {}", self.label(), self.state, self.url),
            None => format!("{} {} {}", self.label(), self.state, self.url),
        }
    }

    /// [`Self::list_line`] for a hidden one, saying so when the setting
    /// hides it rather than the user.
    fn hidden_line(&self) -> String {
        if self.hidden_as_finished() {
            format!("{} (hidden because it is finished)", self.list_line())
        } else {
            self.list_line()
        }
    }

    /// Whether the setting that hides finished pull requests hides it.
    fn hidden_as_finished(&self) -> bool {
        self.hidden_reason == Some(crate::viewmodel::PrHiddenReason::Finished)
    }

    /// Whether it is the pull request `key` names; host and repository
    /// compare without regard to case, as GitHub's do.
    fn is(&self, key: &PrKeyAnswer) -> bool {
        self.number == key.number
            && self.host.eq_ignore_ascii_case(&key.host)
            && self.owner_repo.eq_ignore_ascii_case(&key.owner_repo)
    }

    /// What a change names it by.
    fn key(&self) -> Value {
        json!({ "host": self.host, "owner_repo": self.owner_repo, "number": self.number })
    }
}

/// A pull request as the branch list names it.
#[derive(Clone, Debug, Deserialize)]
struct PrKeyAnswer {
    host: String,
    owner_repo: String,
    number: u64,
}

/// One branch an agent's worktree has been on.
#[derive(Clone, Debug, Deserialize)]
struct BranchAnswer {
    name: String,
    #[serde(default)]
    former_names: Vec<String>,
    #[serde(default)]
    current: bool,
    #[serde(default)]
    first_seen_at: Option<String>,
    #[serde(default)]
    prs: Vec<PrKeyAnswer>,
}

/// `GET …/pull-requests/branches`.
#[derive(Clone, Debug, Deserialize)]
struct BranchesAnswer {
    #[serde(default)]
    branches: Vec<BranchAnswer>,
    #[serde(default)]
    on_no_listed_branch: Vec<PrKeyAnswer>,
}

#[derive(Clone, Debug, Deserialize)]
struct Tab {
    id: String,
    provider: String,
    #[serde(default)]
    has_live_process: bool,
    #[serde(default)]
    held_back_variables: Vec<String>,
    #[serde(default)]
    working: bool,
    #[serde(default)]
    needs_attention: bool,
    #[serde(flatten)]
    failure: TurnFailure,
    #[serde(default)]
    created_at_ms: i64,
}

/// A tab's failed last turn, as the wire carries its two halves.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
struct TurnFailure {
    #[serde(default)]
    turn_failed: bool,
    #[serde(default)]
    turn_failed_unseen: bool,
}

impl Tab {
    /// The tab's state as `dux agents tabs ls` prints it, highest first: the
    /// agents list's ladder, a failed turn being "failed" seen or not.
    fn state(&self) -> &'static str {
        if self.needs_attention {
            "needs you"
        } else if self.failure.turn_failed_unseen {
            "failed"
        } else if self.working {
            "working"
        } else if self.failure.turn_failed {
            "failed"
        } else if self.has_live_process {
            "running"
        } else {
            "stopped"
        }
    }
}

/// An agent's tab a person closed whose program has not exited yet.
#[derive(Clone, Debug, Deserialize)]
struct ClosingTab {
    id: String,
    provider: String,
    /// Its label on the strip, as the server numbers it.
    label: String,
    /// When it was created, which numbers it among the tabs of its provider.
    #[serde(default)]
    created_at_ms: i64,
    /// How many of the agent's open tabs come before it in the strip.
    #[serde(default)]
    open_tabs_before: usize,
}

/// One tab of an agent's strip as the command line lists it, with the label
/// the strip shows it under: an open tab, or one a person closed.
enum StripTab<'a> {
    Open(&'a Tab, String),
    Closing(&'a ClosingTab, String),
}

impl StripTab<'_> {
    fn id(&self) -> &str {
        match self {
            Self::Open(tab, _) => &tab.id,
            Self::Closing(tab, _) => &tab.id,
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Open(_, label) | Self::Closing(_, label) => label,
        }
    }

    fn provider(&self) -> &str {
        match self {
            Self::Open(tab, _) => &tab.provider,
            Self::Closing(tab, _) => &tab.provider,
        }
    }

    fn created_at_ms(&self) -> i64 {
        match self {
            Self::Open(tab, _) => tab.created_at_ms,
            Self::Closing(tab, _) => tab.created_at_ms,
        }
    }

    fn is_open(&self) -> bool {
        match self {
            Self::Open(..) => true,
            Self::Closing(..) => false,
        }
    }

    /// Its state as `dux agents tabs ls` prints it.
    fn state(&self) -> &'static str {
        match self {
            Self::Open(tab, _) => tab.state(),
            Self::Closing(..) => "closing",
        }
    }

    /// Whether it is one of the agent's running tabs; a closing one is not.
    fn running(&self) -> bool {
        match self {
            Self::Open(tab, _) => tab.has_live_process,
            Self::Closing(..) => false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Owner {
    Session { session_id: String },
    Project { project_id: String },
    Standalone { cwd_label: String },
}

#[derive(Clone, Debug, Deserialize)]
struct Terminal {
    id: String,
    owner: Owner,
    label: String,
    #[serde(default)]
    foreground_cmd: Option<String>,
    #[serde(default)]
    remote_viewers: Option<usize>,
    /// Its manual position among terminals.
    #[serde(default)]
    sort_order: u64,
    /// The terminal row a project or standalone terminal is a tab of.
    #[serde(default)]
    row: Option<RowPlace>,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    working: bool,
    #[serde(default)]
    typing: bool,
    /// The agent the terminal's row sits after in the agents list; `None` for
    /// the top and for an agent's own terminal.
    #[serde(default)]
    list_after: Option<String>,
}

/// A terminal a person closed whose shell has not exited yet, as
/// `GET /api/v1/closing-terminals` lists it.
#[derive(Clone, Debug, Deserialize)]
struct ClosingTerminal {
    id: String,
    owner: Owner,
    label: String,
    /// Its manual position, its row's while the row has an open tab.
    #[serde(default)]
    sort_order: u64,
    /// The terminal row a project or standalone terminal is a tab of.
    #[serde(default)]
    row: Option<ClosingRowPlace>,
}

/// The row a closing terminal is a tab of, and its place there.
#[derive(Clone, Debug, Deserialize)]
struct ClosingRowPlace {
    id: String,
    /// How many of the row's open tabs come before it.
    #[serde(default)]
    open_tabs_before: usize,
    /// What the row goes by while every tab of it is closing.
    #[serde(default)]
    list_row: Option<ClosingListRow>,
}

/// What a terminal row whose every tab is closing is named by.
#[derive(Clone, Debug, Deserialize)]
struct ClosingListRow {
    name: String,
}

/// Where a project or standalone terminal sits in its terminal row.
#[derive(Clone, Debug, Deserialize)]
struct RowPlace {
    id: String,
    tab_index: usize,
}

/// A terminal row as the command line names it: its id, the terminals of it
/// in tab order, and the first of them, which it goes by.
struct TerminalRow<'a> {
    id: String,
    tabs: Vec<&'a Terminal>,
}

impl TerminalRow<'_> {
    fn name(&self) -> &str {
        self.tabs
            .first()
            .map_or(self.id.as_str(), |first| &first.label)
    }
}

/// The refusal for naming an agent's terminal where a terminal row is meant.
fn in_no_terminal_row(label: &str) -> CliError {
    CliError::new(
        Exit::Usage,
        format!(
            "{label} belongs to an agent, which keeps its terminals itself, so it is in no terminal row. Name a project or standalone terminal, or its row, as dux terminals ls lists them."
        ),
    )
}

/// A terminal as `dux terminals rm` finds it: open, or closing after a person
/// closed it.
enum ListedTerminal<'a> {
    Open(&'a Terminal),
    Closing(&'a ClosingTerminal),
}

impl ListedTerminal<'_> {
    fn id(&self) -> &str {
        match self {
            Self::Open(terminal) => &terminal.id,
            Self::Closing(terminal) => &terminal.id,
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Open(terminal) => &terminal.label,
            Self::Closing(terminal) => &terminal.label,
        }
    }

    fn owner(&self) -> &Owner {
        match self {
            Self::Open(terminal) => &terminal.owner,
            Self::Closing(terminal) => &terminal.owner,
        }
    }

    fn row_id(&self) -> Option<&str> {
        match self {
            Self::Open(terminal) => terminal.row.as_ref().map(|row| row.id.as_str()),
            Self::Closing(terminal) => terminal.row.as_ref().map(|row| row.id.as_str()),
        }
    }

    fn sort_order(&self) -> u64 {
        match self {
            Self::Open(terminal) => terminal.sort_order,
            Self::Closing(terminal) => terminal.sort_order,
        }
    }
}

/// The terminal row `query` names: a row id, or the id or name of any
/// terminal of the row.
fn find_terminal_row<'a>(
    terminals: &'a [Terminal],
    query: &str,
) -> Result<TerminalRow<'a>, CliError> {
    let named_row = terminals
        .iter()
        .filter_map(|terminal| terminal.row.as_ref())
        .find(|row| row.id == query);
    let id = if let Some(row) = named_row {
        row.id.clone()
    } else {
        let terminal = output::select("terminal", query, terminals, |t| &t.id, |t| &t.label)?;
        let Some(row) = &terminal.row else {
            return Err(in_no_terminal_row(&terminal.label));
        };
        row.id.clone()
    };
    let mut tabs: Vec<&Terminal> = terminals
        .iter()
        .filter(|terminal| terminal.row.as_ref().is_some_and(|row| row.id == id))
        .collect();
    tabs.sort_by_key(|terminal| terminal.row.as_ref().map_or(0, |row| row.tab_index));
    Ok(TerminalRow { id, tabs })
}

/// Whether an agent is working or waits for the user, as the list states it.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
struct Activity {
    #[serde(default)]
    working: bool,
    #[serde(default)]
    needs_attention: bool,
    #[serde(default)]
    turn_failed_unseen: bool,
}

impl Activity {
    /// Whether the agent floats under the activity sort, by the sidebar's rule.
    fn is_hot(self) -> bool {
        crate::flat_list::agent_is_hot(crate::engine::tab_status::TabStatus {
            working: self.working,
            needs_you: self.needs_attention,
            failed: self
                .turn_failed_unseen
                .then_some(crate::engine::tab_status::TurnFailure::Unseen),
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Agent {
    id: String,
    #[serde(default)]
    title: Option<String>,
    provider: String,
    #[serde(default)]
    auto_reopen_enabled: bool,
    #[serde(default)]
    rename_warning_pr: Option<u64>,
    workspace: Workspace,
    status: String,
    #[serde(default)]
    slot_tab_id: String,
    #[serde(flatten)]
    activity: Activity,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    pr: Option<Pr>,
    #[serde(default)]
    prs: Vec<Pr>,
    #[serde(default)]
    prs_hidden: Vec<Pr>,
    #[serde(default)]
    pr_sort: String,
    #[serde(default)]
    tabs: Vec<Tab>,
    #[serde(default)]
    closing_tabs: Vec<ClosingTab>,
    #[serde(default)]
    terminals: Vec<Terminal>,
    #[serde(default)]
    closing_terminals: Vec<ClosingTerminal>,
    #[serde(default)]
    removing: bool,
    #[serde(default)]
    remote_viewers: Option<usize>,
}

impl Agent {
    /// The agent's name, by the rule both surfaces show it with: its title,
    /// else its branch, else its folder's own name.
    fn name(&self) -> String {
        if let Some(title) = &self.title {
            return title.clone();
        }
        match &self.workspace {
            Workspace::Managed { branch_name, .. } | Workspace::External { branch_name, .. } => {
                branch_name.clone()
            }
            Workspace::Folder { folder_path, .. } => {
                Path::new(folder_path).file_name().map_or_else(
                    || folder_path.clone(),
                    |name| name.to_string_lossy().into_owned(),
                )
            }
        }
    }

    fn project_id(&self) -> Option<&str> {
        match &self.workspace {
            Workspace::Managed { project_id, .. } | Workspace::External { project_id, .. } => {
                Some(project_id)
            }
            Workspace::Folder { .. } => None,
        }
    }

    /// The branch its worktree is on, `None` for a standalone agent.
    fn branch_name(&self) -> Option<&str> {
        match &self.workspace {
            Workspace::Managed { branch_name, .. } | Workspace::External { branch_name, .. } => {
                Some(branch_name)
            }
            Workspace::Folder { .. } => None,
        }
    }

    /// Where the agent works: its worktree, or the folder it was started in.
    fn directory(&self) -> &str {
        match &self.workspace {
            Workspace::Managed { worktree_path, .. }
            | Workspace::External { worktree_path, .. } => worktree_path,
            Workspace::Folder { folder_path, .. } => folder_path,
        }
    }

    fn state(&self) -> &str {
        if self.removing {
            "removing"
        } else {
            &self.status
        }
    }

    /// The open tabs' names as the strip shows them, in their order.
    fn tab_labels(&self) -> Vec<String> {
        self.strip()
            .into_iter()
            .filter_map(|tab| match tab {
                StripTab::Open(_, label) => Some(label),
                StripTab::Closing(..) => None,
            })
            .collect()
    }

    /// The strip as it is drawn: the open tabs numbered by the engine's rule,
    /// and each closing one in its place under the label the server sent.
    fn strip(&self) -> Vec<StripTab<'_>> {
        let mut strip: Vec<StripTab<'_>> = self
            .tabs
            .iter()
            .map(|tab| StripTab::Open(tab, String::new()))
            .collect();
        for closing in &self.closing_tabs {
            let at = strip
                .iter()
                .enumerate()
                .filter(|(_, tab)| tab.is_open())
                .nth(closing.open_tabs_before)
                .map_or(strip.len(), |(at, _)| at);
            strip.insert(at, StripTab::Closing(closing, closing.label.clone()));
        }
        let keyed: Vec<(String, i64)> = strip
            .iter()
            .map(|tab| (tab.provider().to_string(), tab.created_at_ms()))
            .collect();
        let keyed: Vec<(&str, i64)> = keyed
            .iter()
            .map(|(provider, created)| (provider.as_str(), *created))
            .collect();
        for (tab, label) in strip.iter_mut().zip(crate::agent_tabs::tab_labels(&keyed)) {
            if let StripTab::Open(_, open) = tab {
                *open = label;
            }
        }
        strip
    }
}

/// The terminals with the projects and agents that own them, read fresh:
/// right after a change, the workspace document may not have caught up.
struct WorkspaceDocument {
    projects: Vec<Project>,
    sessions: Vec<Agent>,
    terminals: Vec<Terminal>,
}

impl WorkspaceDocument {
    fn read(client: &Client) -> Result<Self, CliError> {
        Ok(Self {
            projects: projects(client)?,
            sessions: agents(client)?,
            terminals: client.get_json("/api/v1/terminals")?,
        })
    }
}

fn projects(client: &Client) -> Result<Vec<Project>, CliError> {
    client.get_json("/api/v1/projects")
}

fn agents(client: &Client) -> Result<Vec<Agent>, CliError> {
    client.get_json("/api/v1/sessions")
}

fn find_project<'a>(projects: &'a [Project], query: &str) -> Result<&'a Project, CliError> {
    output::select("project", query, projects, |p| &p.id, |p| &p.name)
}

/// The agent `query` names, by id or by a name only it has.
fn find_agent(client: &Client, query: &str) -> Result<Agent, CliError> {
    let agents = agents(client)?;
    let names: Vec<(String, String)> = agents.iter().map(|a| (a.id.clone(), a.name())).collect();
    let found = output::select("agent", query, &names, |n| &n.0, |n| &n.1)?;
    let id = found.0.clone();
    Ok(agents.into_iter().find(|a| a.id == id).expect("selected"))
}

/// The agent `query` names among the rows the sidebar shows: one being deleted
/// is not a row.
fn find_sidebar_agent(client: &Client, query: &str) -> Result<Agent, CliError> {
    let agents: Vec<Agent> = agents(client)?
        .into_iter()
        .filter(|agent| !agent.removing)
        .collect();
    let names: Vec<(String, String)> = agents.iter().map(|a| (a.id.clone(), a.name())).collect();
    let found = output::select("agent", query, &names, |n| &n.0, |n| &n.1)?;
    let id = found.0.clone();
    Ok(agents.into_iter().find(|a| a.id == id).expect("selected"))
}

/// The tab of `agent` that `query` names, by id or by its strip label.
fn find_tab<'a>(agent: &'a Agent, query: &str) -> Result<(&'a Tab, String), CliError> {
    let labelled: Vec<(&Tab, String)> = agent.tabs.iter().zip(agent.tab_labels()).collect();
    let found = output::select("tab", query, &labelled, |t| &t.0.id, |t| &t.1)?;
    Ok((found.0, found.1.clone()))
}

/// `yes` for a JSON `true`, blank for anything else.
fn yes_or_blank(value: Option<&Value>) -> String {
    let flag = value.and_then(Value::as_bool).unwrap_or(false);
    if flag { "yes" } else { "" }.to_string()
}

/// `text` with its first character written as a capital.
pub(crate) fn sentence_start(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The providers the running dux has configured, as `GET /api/v1/providers`
/// lists them.
fn configured_providers(client: &Client) -> Result<Vec<String>, CliError> {
    #[derive(Deserialize)]
    struct Entry {
        name: String,
    }
    #[derive(Deserialize)]
    struct Answer {
        providers: Vec<Entry>,
    }
    let answer: Answer = client.get_json("/api/v1/providers")?;
    Ok(answer
        .providers
        .into_iter()
        .map(|entry| entry.name)
        .collect())
}

/// Refuse a provider the running dux does not have, before anything is asked
/// or sent.
fn check_provider(client: &Client, provider: &str) -> Result<(), CliError> {
    if configured_providers(client)?
        .iter()
        .any(|name| name == provider)
    {
        return Ok(());
    }
    Err(CliError::new(
        Exit::Usage,
        crate::provider::provider_not_configured(provider).plain(),
    ))
}

/// Whether the agent's branch has a pushed copy, from `branch-pushed`. A read
/// that fails says nothing, as the browser's rename dialog does.
fn branch_pushed(client: &Client, agent_id: &str) -> bool {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        pushed: Option<bool>,
    }
    client
        .get_json::<Answer>(&format!(
            "/api/v1/sessions/{}/branch-pushed",
            segment(agent_id)
        ))
        .is_ok_and(|answer| answer.pushed == Some(true))
}

/// `dux projects ls`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses.
pub fn projects_ls(client: &Client, shape: Shape) -> Result<String, CliError> {
    let agents = agents(client)?;
    let rows = projects(client)?
        .into_iter()
        .map(|project| {
            let count = agents
                .iter()
                .filter(|a| !a.removing && a.project_id() == Some(project.id.as_str()))
                .count();
            Row {
                id: project.id.clone(),
                cells: vec![
                    project.id.clone(),
                    project.name.clone(),
                    project.path.clone(),
                    project.current_branch.clone(),
                    project.branch_status.replace('_', " "),
                    count.to_string(),
                ],
                json: json!({
                    "id": project.id,
                    "name": project.name,
                    "path": project.path,
                    "branch": project.current_branch,
                    "branch_status": project.branch_status,
                    "agents": count,
                }),
            }
        })
        .collect();
    Ok(output::render(
        &Listing {
            headers: vec!["ID", "NAME", "PATH", "BRANCH", "BRANCH STATUS", "AGENTS"],
            rows,
        },
        shape,
    ))
}

/// `dux projects show <p>`. The project's environment is named, never
/// printed: its values are often secrets.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single project.
pub fn projects_show(client: &Client, query: &str) -> Result<String, CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    let agents: Vec<String> = agents(client)?
        .into_iter()
        .filter(|a| a.project_id() == Some(project.id.as_str()))
        .map(|a| a.id)
        .collect();
    Ok(output::details(&json!({
        "id": project.id,
        "name": project.name,
        "path": project.path,
        "path_missing": project.path_missing,
        "branch": project.current_branch,
        "branch_status": project.branch_status,
        "leading_branch": project.leading_branch,
        "default_provider": project.default_provider,
        "explicit_default_provider": project.explicit_default_provider,
        "inherits_default_provider": project.explicit_default_provider.is_none(),
        "auto_reopen": match project.auto_reopen_agents {
            Some(true) => "on",
            Some(false) => "off",
            None => "inherits the global setting",
        },
        "startup_command": project
            .startup_command
            .as_deref()
            .map_or_else(|| "(none)".to_string(), one_line),
        "startup_command_set": project.startup_command.is_some(),
        "env": project.env.keys().collect::<Vec<_>>(),
        "agents": agents,
    })))
}

/// `text` as one `show` line: as it is, unless it spans lines or starts with a
/// double quote, when it is a JSON string a script decodes.
fn one_line(text: &str) -> String {
    if text.contains(['\n', '\r']) || text.starts_with('"') {
        Value::from(text).to_string()
    } else {
        text.to_string()
    }
}

/// `dux projects worktrees ls <p>`: every worktree the worktree manager
/// lists, dux's, the person's and those dux cannot tell who made, each with
/// who made it, whether an agent can be started in it, and what its row in the
/// manager says besides.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single project.
pub fn worktrees_ls(client: &Client, query: &str, shape: Shape) -> Result<String, CliError> {
    #[derive(Deserialize)]
    struct Listed {
        entries: Vec<Value>,
        persons: Vec<Value>,
        unknown: Vec<Value>,
    }
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    let names: BTreeMap<String, String> = agents(client)?
        .into_iter()
        .map(|a| (a.id.clone(), a.name()))
        .collect();
    let listed: Listed = client.get_json(&format!(
        "/api/v1/projects/{}/worktrees",
        segment(&project.id)
    ))?;
    let text = |entry: &Value, field: &str| {
        entry
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let flag = |entry: &Value, field: &str| yes_or_blank(entry.get(field));
    // Who made it, and the word or sentence the table says it with: one dux
    // cannot tell who made is named by why it cannot.
    let unknown = |entry: &Value| {
        let why = entry
            .get("maker_doubt")
            .and_then(|doubt| serde_json::from_value(doubt.clone()).ok())
            .map_or_else(
                || "dux cannot tell who made it.".to_string(),
                |doubt| {
                    crate::project_browser::worktree_unavailable_caption(
                        &crate::worker::WorktreeUnavailable::MakerUnknown(doubt),
                    )
                    .plain()
                },
            );
        ("unknown", why)
    };
    let row = |mut entry: Value, (made_by, said): (&str, String), can_start: bool| {
        let held_by = entry
            .get("agent_id")
            .and_then(Value::as_str)
            .map_or_default(|id| names.get(id).cloned().unwrap_or_else(|| id.to_string()));
        let cells = vec![
            text(&entry, "worktree_path"),
            text(&entry, "branch_name"),
            said,
            if can_start { "yes" } else { "no" }.to_string(),
            flag(&entry, "dirty"),
            held_by,
            text(&entry, "in_use"),
            flag(&entry, "being_removed"),
            note_of(&entry),
        ];
        if let Some(fields) = entry.as_object_mut() {
            fields.insert("made_by".to_string(), json!(made_by));
            fields.insert("agent_can_start".to_string(), json!(can_start));
        }
        Row {
            id: text(&entry, "worktree_path"),
            cells,
            json: entry,
        }
    };
    let duxs = listed.entries.into_iter().map(|entry| {
        let made_by = match entry.get("maker").and_then(Value::as_str) {
            Some("unknown") => unknown(&entry),
            _ => ("dux", "dux".to_string()),
        };
        let can_start = entry.get("adoptable").and_then(Value::as_bool) == Some(true);
        row(entry, made_by, can_start)
    });
    let persons = listed.persons.into_iter().map(|entry| {
        let can_start = entry.get("unavailable").is_some_and(Value::is_null);
        row(entry, ("you", "you".to_string()), can_start)
    });
    let unknowns = listed.unknown.into_iter().map(|entry| {
        let made_by = unknown(&entry);
        row(entry, made_by, false)
    });
    let rows = duxs.chain(persons).chain(unknowns).collect();
    Ok(output::render(
        &Listing {
            headers: vec![
                "PATH",
                "BRANCH",
                "MADE BY",
                "NEW AGENT",
                "DIRTY",
                "HELD BY",
                "IN USE",
                "REMOVING",
                "NOTE",
            ],
            rows,
        },
        shape,
    ))
}

/// What the worktree manager's row `entry` says besides its branch and path, as plain text.
fn note_of(entry: &Value) -> String {
    entry
        .get("note")
        .and_then(|note| serde_json::from_value::<crate::prose::Prose>(note.clone()).ok())
        .map_or_default(|note| note.plain())
}

/// What `dux agents ls` lists of each agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentColumns {
    /// Every column.
    All,
    /// Only its id and the folder it works in (`--worktrees`).
    Worktree,
}

/// `dux agents ls`, of one project when `project` names one, with `columns`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `project` names no single project.
pub fn agents_ls(
    client: &Client,
    project: Option<&str>,
    columns: AgentColumns,
    shape: Shape,
) -> Result<String, CliError> {
    let projects = projects(client)?;
    let only = project
        .map(|query| find_project(&projects, query).map(|p| p.id.clone()))
        .transpose()?;
    let project_names: BTreeMap<&str, &str> = projects
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let listed = agents(client)?
        .into_iter()
        .filter(|a| only.is_none() || a.project_id() == only.as_deref());
    if columns == AgentColumns::Worktree {
        let rows = listed
            .map(|agent| Row {
                id: agent.id.clone(),
                cells: vec![agent.id.clone(), agent.directory().to_string()],
                json: json!({ "id": agent.id, "worktree_path": agent.directory() }),
            })
            .collect();
        return Ok(output::render(
            &Listing {
                headers: vec!["ID", "WORKTREE"],
                rows,
            },
            shape,
        ));
    }
    let rows = listed
        .map(|agent| {
            let project_name = |project_id: &String| {
                project_names
                    .get(project_id.as_str())
                    .map_or(project_id.clone(), std::string::ToString::to_string)
            };
            let project_cell = match &agent.workspace {
                Workspace::Managed { project_id, .. } => project_name(project_id),
                Workspace::External { project_id, .. } => {
                    format!("{} (your own worktree)", project_name(project_id))
                }
                Workspace::Folder { folder_label, .. } => format!("folder {folder_label}"),
            };
            let running = agent.tabs.iter().filter(|t| t.has_live_process).count();
            let viewers = agent.remote_viewers.unwrap_or(0);
            Row {
                id: agent.id.clone(),
                cells: vec![
                    agent.id.clone(),
                    agent.name(),
                    project_cell,
                    agent.directory().to_string(),
                    agent.provider.clone(),
                    agent.state().to_string(),
                    format!("{running}/{}", agent.tabs.len()),
                    viewers.to_string(),
                ],
                json: json!({
                    "id": agent.id,
                    "name": agent.name(),
                    "project": agent.project_id(),
                    "workspace": agent.workspace.kind_shown(),
                    "branch": agent.branch_name(),
                    "folder": match &agent.workspace {
                        Workspace::Folder { folder_path, .. } => Some(folder_path),
                        Workspace::Managed { .. } | Workspace::External { .. } => None,
                    },
                    "worktree_path": agent.directory(),
                    "provider": agent.provider,
                    "state": agent.state(),
                    "tabs": agent.tabs.len(),
                    "running_tabs": running,
                    "remote_viewers": viewers,
                    "pull_requests": agent.prs.len(),
                    "pull_request": agent.pr.as_ref().map(Pr::shown_line),
                }),
            }
        })
        .collect();
    Ok(output::render(
        &Listing {
            headers: vec![
                "ID", "NAME", "PROJECT", "WORKTREE", "PROVIDER", "STATE", "TABS", "BROWSERS",
            ],
            rows,
        },
        shape,
    ))
}

/// One line per running tab that was started without some inherited variables:
/// the tab and the names, never the values.
fn held_back_lines(agent: &Agent) -> Vec<String> {
    agent
        .tabs
        .iter()
        .filter(|tab| !tab.held_back_variables.is_empty())
        .map(|tab| format!("{}: {}", tab.id, tab.held_back_variables.join(", ")))
        .collect()
}

/// `dux agents show <a>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
///
/// # Panics
///
/// Never: the fields are built as a JSON object literal.
pub fn agents_show(client: &Client, query: &str) -> Result<String, CliError> {
    let agent = find_agent(client, query)?;
    let tabs: Vec<String> = agent
        .strip()
        .iter()
        .map(|tab| {
            let state = match tab {
                StripTab::Open(open, _) if open.has_live_process => "running",
                StripTab::Open(..) => "stopped",
                StripTab::Closing(..) => "closing",
            };
            format!(
                "{} ({}, {}, {state})",
                tab.id(),
                tab.label(),
                tab.provider()
            )
        })
        .collect();
    let terminals: Vec<String> = agent
        .terminals
        .iter()
        .map(|t| format!("{} ({})", t.id, t.label))
        .chain(
            agent
                .closing_terminals
                .iter()
                .map(|t| format!("{} ({}, closing)", t.id, t.label)),
        )
        .collect();
    let held_back = held_back_lines(&agent);
    let mut shown = json!({
        "id": agent.id,
        "name": agent.name(),
        "provider": agent.provider,
        "auto_reopen": if agent.auto_reopen_enabled { "on" } else { "off" },
        "state": agent.state(),
        "tabs": tabs,
        "terminals": terminals,
        "held_back_variables": (!held_back.is_empty()).then_some(held_back),
        "remote_viewers": agent.remote_viewers,
        "pull_request": agent.pr.as_ref().map(Pr::shown_line),
        "pull_requests": agent.prs.iter().map(Pr::list_line).collect::<Vec<_>>(),
        "pull_requests_hidden": agent.prs_hidden.iter().map(Pr::hidden_line).collect::<Vec<_>>(),
    });
    let fields = shown.as_object_mut().expect("an object");
    match &agent.workspace {
        Workspace::Managed {
            project_id,
            branch_name,
            worktree_path,
            ..
        } => {
            fields.insert("workspace".into(), agent.workspace.kind_shown().into());
            fields.insert("project".into(), project_id.clone().into());
            fields.insert("branch".into(), branch_name.clone().into());
            fields.insert("worktree_path".into(), worktree_path.clone().into());
        }
        Workspace::External {
            project_id,
            branch_name,
            worktree_path,
            ..
        } => {
            fields.insert("workspace".into(), agent.workspace.kind_shown().into());
            fields.insert("project".into(), project_id.clone().into());
            fields.insert("branch".into(), branch_name.clone().into());
            fields.insert("worktree_path".into(), worktree_path.clone().into());
            fields.insert(
                "note".into(),
                "You made this worktree, so dux never deletes it or its branch.".into(),
            );
        }
        Workspace::Folder { folder_path, .. } => {
            fields.insert("workspace".into(), "folder".into());
            fields.insert("folder".into(), folder_path.clone().into());
        }
    }
    Ok(output::details(&shown))
}

/// `dux agents tabs ls <a>`, in strip order.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
pub fn tabs_ls(client: &Client, query: &str, shape: Shape) -> Result<String, CliError> {
    let agent = find_agent(client, query)?;
    let rows = agent
        .strip()
        .iter()
        .map(|tab| {
            let state = tab.state();
            Row {
                id: tab.id().to_string(),
                cells: vec![
                    tab.id().to_string(),
                    tab.label().to_string(),
                    tab.provider().to_string(),
                    state.to_string(),
                ],
                json: json!({
                    "id": tab.id(),
                    "label": tab.label(),
                    "provider": tab.provider(),
                    "running": tab.running(),
                    "state": state,
                }),
            }
        })
        .collect();
    Ok(output::render(
        &Listing {
            headers: vec!["ID", "LABEL", "PROVIDER", "STATE"],
            rows,
        },
        shape,
    ))
}

/// The pull request of `agent` that `query` names, as an attach reads it: a URL, `owner/repo#n`
/// (any host), or `#n` / `n` (any repository). Hidden ones count.
fn find_pr<'a>(agent: &'a Agent, query: &str) -> Result<&'a Pr, CliError> {
    let every = agent.prs.iter().chain(&agent.prs_hidden);
    let named = crate::pr_reference::parse_typed_reference(query).ok();
    let repository = named.as_ref().and_then(|named| named.owner_repo.as_deref());
    let shown = match (&named, repository) {
        (
            Some(TypedReference {
                number: Some(number),
                ..
            }),
            None,
        ) => format!("#{number}"),
        _ => query.trim().to_string(),
    };
    let matches: Vec<&Pr> = match &named {
        Some(
            reference @ TypedReference {
                number: Some(number),
                ..
            },
        ) => every
            .filter(|pr| {
                pr.number == *number
                    && (repository.is_none() || reference.matches(&pr.host, &pr.owner_repo))
            })
            .collect(),
        _ => Vec::new(),
    };
    let agent_name = agent.name();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(CliError::new(
            Exit::Failed,
            format!(
                "agent {agent_name} has no pull request {shown}; dux agents prs ls {} lists them",
                agent.id
            ),
        )),
        many => {
            let urls: Vec<&str> = many.iter().map(|pr| pr.url.as_str()).collect();
            let how = match repository {
                Some(_) => "name one by its URL".to_string(),
                None => format!("name one as owner/repo{shown} or by its URL"),
            };
            Err(CliError::new(
                Exit::Usage,
                format!(
                    "{} pull requests on agent {agent_name} are {shown}: {}; {how}",
                    many.len(),
                    urls.join(", ")
                ),
            ))
        }
    }
}

/// `dux agents prs ls <a>`: the shown ones in the agent's order, the one its
/// banner shows first, then the hidden ones.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
pub fn prs_ls(client: &Client, query: &str, shape: Shape) -> Result<String, CliError> {
    let agent = find_agent(client, query)?;
    let positions = (1..).map(Some).take(agent.prs.len());
    let rows = agent
        .prs
        .iter()
        .zip(positions)
        .chain(agent.prs_hidden.iter().map(|pr| (pr, None)))
        .map(|(pr, position): (&Pr, Option<usize>)| Row {
            id: pr.url.clone(),
            cells: vec![
                position.map_or_else(
                    || {
                        if pr.hidden_as_finished() {
                            "hidden (finished)".to_string()
                        } else {
                            "hidden".to_string()
                        }
                    },
                    |n| n.to_string(),
                ),
                pr.label(),
                pr.state.clone(),
                pr.branch().unwrap_or_default().to_string(),
                pr.source().to_string(),
                pr.url.clone(),
                pr.title.clone(),
            ],
            json: json!({
                "position": position,
                "shown": position == Some(1),
                "hidden": position.is_none(),
                "hidden_reason": pr.hidden_reason,
                "host": pr.host,
                "owner_repo": pr.owner_repo,
                "number": pr.number,
                "state": pr.state,
                "head_branch": pr.head_branch,
                "found": pr.found,
                "attached": pr.attached,
                "url": pr.url,
                "title": pr.title,
                "created_at": pr.created_at,
                "updated_at": pr.updated_at,
            }),
        })
        .collect();
    let mut out = output::render(
        &Listing {
            headers: vec!["POS", "PR", "STATE", "BRANCH", "SOURCE", "URL", "TITLE"],
            rows,
        },
        shape,
    );
    if shape == Shape::Table && agent.pr_sort == "manual" {
        let _ = writeln!(
            out,
            "In your own order (dux agents prs sort {} auto goes back).",
            agent.id
        );
    }
    Ok(out)
}

/// `dux agents prs branches <a>`: every branch the agent's worktree has been on, current first
/// and the rest newest first, with its pull requests; then the pull requests on none of them.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent or a
/// standalone one.
pub fn prs_branches(client: &Client, query: &str, shape: Shape) -> Result<String, CliError> {
    let agent = branch_pr_agent(client, query)?;
    let answer: BranchesAnswer = client.get_json(&format!(
        "/api/v1/sessions/{}/pull-requests/branches",
        segment(&agent.id)
    ))?;
    let named = |keys: &[PrKeyAnswer]| -> (String, Vec<Value>) {
        let mut words = Vec::new();
        let mut objects = Vec::new();
        for key in keys {
            let shown = agent.prs.iter().find(|pr| pr.is(key));
            let hidden = agent.prs_hidden.iter().find(|pr| pr.is(key));
            let Some(pr) = shown.or(hidden) else {
                words.push(format!("{}#{}", key.owner_repo, key.number));
                objects.push(json!({
                    "host": key.host,
                    "owner_repo": key.owner_repo,
                    "number": key.number,
                    "state": null,
                    "hidden": null,
                    "url": null,
                }));
                continue;
            };
            let suffix = if hidden.is_some() { " (hidden)" } else { "" };
            words.push(format!("{} {}{suffix}", pr.label(), pr.state));
            objects.push(json!({
                "host": pr.host,
                "owner_repo": pr.owner_repo,
                "number": pr.number,
                "state": pr.state,
                "hidden": hidden.is_some(),
                "url": pr.url,
            }));
        }
        (words.join(", "), objects)
    };
    let mut rows: Vec<Row> = answer
        .branches
        .iter()
        .map(|branch| {
            let (words, objects) = named(&branch.prs);
            Row {
                id: branch.name.clone(),
                cells: vec![
                    branch.name.clone(),
                    if branch.current { "yes" } else { "" }.to_string(),
                    branch.first_seen_at.clone().unwrap_or_default(),
                    branch.former_names.join(", "),
                    words,
                ],
                json: json!({
                    "branch": branch.name,
                    "current": branch.current,
                    "first_seen_at": branch.first_seen_at,
                    "former_names": branch.former_names,
                    "pull_requests": objects,
                }),
            }
        })
        .collect();
    // The pull requests on no listed branch have no branch to be the id of,
    // so a list of ids leaves them out.
    if !answer.on_no_listed_branch.is_empty() && shape != Shape::Ids {
        let (words, objects) = named(&answer.on_no_listed_branch);
        rows.push(Row {
            id: String::new(),
            cells: vec![
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                words,
            ],
            json: json!({
                "branch": null,
                "current": false,
                "first_seen_at": null,
                "former_names": [],
                "pull_requests": objects,
            }),
        });
    }
    Ok(output::render(
        &Listing {
            headers: vec!["BRANCH", "CURRENT", "FIRST SEEN", "FORMER NAMES", "PRS"],
            rows,
        },
        shape,
    ))
}

/// What a terminal belongs to, in words.
fn owner_words(owner: &Owner, document: &WorkspaceDocument) -> String {
    match owner {
        Owner::Session { session_id } => {
            let name = document
                .sessions
                .iter()
                .find(|a| &a.id == session_id)
                .map_or(session_id.clone(), Agent::name);
            format!("agent {name}")
        }
        Owner::Project { project_id } => {
            let name = document
                .projects
                .iter()
                .find(|p| &p.id == project_id)
                .map_or(project_id.clone(), |p| p.name.clone());
            format!("project {name}")
        }
        Owner::Standalone { cwd_label } => format!("standalone in {cwd_label}"),
    }
}

/// `dux terminals ls`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses.
pub fn terminals_ls(client: &Client, shape: Shape) -> Result<String, CliError> {
    let document = WorkspaceDocument::read(client)?;
    let closing = closing_terminals(client)?;
    let listed = terminals_in_list_order(&document.terminals, &closing);
    // Each row's tabs are counted as its strip draws them, its closing ones
    // included, so a tab keeps its place while another one closes.
    let place = |at: usize| -> Option<(String, usize, usize)> {
        let row = listed[at].row_id()?;
        let tabs: Vec<usize> = (0..listed.len())
            .filter(|other| listed[*other].row_id() == Some(row))
            .collect();
        let tab = tabs.iter().position(|other| *other == at)? + 1;
        Some((row.to_string(), tab, tabs.len()))
    };
    let rows: Vec<Row> = listed
        .iter()
        .enumerate()
        .map(|(at, entry)| {
            let place = place(at);
            let owner = owner_words(entry.owner(), &document);
            let (kind, owner_id) = owner_kind(entry.owner());
            let (row, tab) = place.as_ref().map_or_else(
                || (String::new(), String::new()),
                |(row, tab, tabs)| (row.clone(), format!("{tab}/{tabs}")),
            );
            let (state, running, viewers) = match entry {
                ListedTerminal::Open(terminal) => (
                    "open",
                    terminal.foreground_cmd.clone(),
                    Some(terminal.remote_viewers.unwrap_or(0)),
                ),
                ListedTerminal::Closing(_) => ("closing", None, None),
            };
            Row {
                id: entry.id().to_string(),
                cells: vec![
                    entry.id().to_string(),
                    entry.label().to_string(),
                    owner.clone(),
                    row,
                    tab,
                    state.to_string(),
                    running.clone().unwrap_or_default(),
                    viewers.map_or_default(|count| count.to_string()),
                ],
                json: json!({
                    "id": entry.id(),
                    "label": entry.label(),
                    "owner": kind,
                    "owner_id": owner_id,
                    "owner_name": owner,
                    "row": place.as_ref().map(|(row, _, _)| row),
                    "tab": place.as_ref().map(|(_, tab, _)| tab),
                    "tabs": place.as_ref().map(|(_, _, tabs)| tabs),
                    "state": state,
                    "running": running,
                    "remote_viewers": viewers,
                }),
            }
        })
        .collect();
    Ok(output::render(
        &Listing {
            headers: vec![
                "ID", "LABEL", "OWNER", "ROW", "TAB", "STATE", "RUNNING", "BROWSERS",
            ],
            rows,
        },
        shape,
    ))
}

/// The terminals a person closed whose shell has not exited yet.
fn closing_terminals(client: &Client) -> Result<Vec<ClosingTerminal>, CliError> {
    client.get_json("/api/v1/closing-terminals")
}

/// The open terminals in the order the server lists them, with each closing
/// one where the agents list draws it: in its row before the open tab its place
/// names, or after the row's last tab; a row whose every tab is closing, and
/// an agent's closing terminal, where its manual order puts it.
fn terminals_in_list_order<'a>(
    open: &'a [Terminal],
    closing: &'a [ClosingTerminal],
) -> Vec<ListedTerminal<'a>> {
    let mut listed: Vec<ListedTerminal<'a>> = open.iter().map(ListedTerminal::Open).collect();
    for terminal in closing {
        let in_open_row = terminal.row.as_ref().filter(|place| {
            open.iter()
                .any(|t| t.row.as_ref().is_some_and(|row| row.id == place.id))
        });
        let at = match in_open_row {
            Some(place) => listed
                .iter()
                .position(|entry| match entry {
                    ListedTerminal::Open(t) => t.row.as_ref().is_some_and(|row| {
                        row.id == place.id && row.tab_index == place.open_tabs_before
                    }),
                    ListedTerminal::Closing(_) => false,
                })
                .or_else(|| {
                    listed
                        .iter()
                        .rposition(|entry| entry.row_id() == Some(place.id.as_str()))
                        .map(|last| last + 1)
                })
                .unwrap_or(listed.len()),
            None => listed
                .iter()
                .position(|entry| entry.sort_order() > terminal.sort_order)
                .unwrap_or(listed.len()),
        };
        listed.insert(at, ListedTerminal::Closing(terminal));
    }
    listed
}

/// A terminal owner's kind and id as the listings' JSON names them.
fn owner_kind(owner: &Owner) -> (&'static str, Option<&String>) {
    match owner {
        Owner::Session { session_id } => ("agent", Some(session_id)),
        Owner::Project { project_id } => ("project", Some(project_id)),
        Owner::Standalone { .. } => ("standalone", None),
    }
}

/// What a change does when another device drives what it would change or
/// end, or lost its connection while driving it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfAttached {
    /// Refuse, naming who.
    Refuse,
    /// Go ahead anyway (`--dangerously-ignore-connected`).
    GoAhead,
}

/// Whether a removal deletes the worktrees too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Worktrees {
    /// They stay on disk.
    Keep,
    /// They are deleted.
    Delete,
}

impl Worktrees {
    fn deleted(self) -> bool {
        self == Worktrees::Delete
    }
}

/// Whether a create agrees to a review copy of a pull request whose own
/// branch cannot be used as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewCopy {
    /// Not agreed: a create that needs one is refused.
    NotAgreed,
    /// Agreed (`--review-copy`).
    Agreed,
}

impl ReviewCopy {
    fn agreed(self) -> bool {
        self == ReviewCopy::Agreed
    }
}

/// The choices `dux projects add` passes along.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectAddChoices {
    /// Check out the default branch in the folder first.
    pub checkout_default: bool,
    /// Make the folder a git repository when it is not one.
    pub init_repo: bool,
}

/// What was wrong with the list a move was computed from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaleKind {
    Sidebar,
    Projects,
    Tabs,
}

impl StaleKind {
    fn refusal(self) -> CliError {
        let message = match self {
            Self::Sidebar => {
                "The sidebar's list changed while this command was moving the row, so nothing was \
                 moved. Run the command again to place the row from the new order."
            }
            Self::Projects => {
                "The project list changed while this command was moving the project, so nothing \
                 was moved. Run the command again to place the project from the new order."
            }
            Self::Tabs => {
                "The agent's tabs changed while this command was moving the tab, so nothing was \
                 moved. Run the command again to place the tab from the new order."
            }
        };
        CliError::new(Exit::Failed, message)
    }
}

/// A change worked out and not sent yet: what to ask before it, and the
/// request that makes it.
#[derive(Debug)]
pub struct Planned {
    /// The question asked before it goes ahead, naming what it changes.
    pub question: String,
    /// A sentence printed before the question, for what the answer is agreeing
    /// to beyond what the question says.
    pub notice: Option<String>,
    /// When set, nothing is sent: this is what the command prints.
    nothing: Option<String>,
    /// What the dux's stale-list refusal means for this change.
    stale: Option<StaleKind>,
    /// The sentence to print when the change succeeded, instead of the record's.
    success: Option<String>,
    method: Method,
    path: String,
    body: Option<Value>,
    /// The sentence printed on stderr when the command does not wait and the
    /// change is still running; stdout then carries only the operation's id.
    started: Option<String>,
}

impl Planned {
    fn new(question: String, method: Method, path: String, body: Option<Value>) -> Self {
        Self {
            question,
            notice: None,
            nothing: None,
            stale: None,
            success: None,
            method,
            path,
            body,
            started: None,
        }
    }

    /// A change that would change nothing: print this and send no request.
    fn nothing(message: String) -> Self {
        Self {
            question: String::new(),
            notice: None,
            nothing: Some(message),
            stale: None,
            success: None,
            method: Method::Post,
            path: String::new(),
            body: None,
            started: None,
        }
    }

    /// The sentence a finished change prints, in place of its record's own.
    fn saying(mut self, success: String) -> Self {
        self.success = Some(success);
        self
    }

    /// Read the dux's `409 {"error":"changed"}` as what this move's list
    /// changing means.
    fn stale(mut self, kind: StaleKind) -> Self {
        self.stale = Some(kind);
        self
    }

    /// What to print instead of sending, when the change would change nothing.
    pub fn nothing_message(&self) -> Option<&str> {
        self.nothing.as_deref()
    }

    /// Go ahead even though another device drives what this changes or ends,
    /// or lost its connection while driving it, when `if_attached` says so.
    fn forced(mut self, if_attached: IfAttached) -> Self {
        if self.nothing.is_some() {
            return self;
        }
        self.path = with_force(self.path, if_attached);
        self
    }
}

/// `path` with `force_connected=true` appended when `if_attached` says to go ahead.
pub(crate) fn with_force(mut path: String, if_attached: IfAttached) -> String {
    if if_attached == IfAttached::GoAhead {
        let separator = if path.contains('?') { '&' } else { '?' };
        path.push(separator);
        path.push_str("force_connected=true");
    }
    path
}

/// A change the dux finishes before it answers, so there is no operation record
/// to follow: the answer itself is the outcome.
#[derive(Debug)]
pub struct AnsweredChange {
    /// The question asked before it goes ahead, naming what it changes.
    pub question: String,
    method: Method,
    path: String,
    body: Option<Value>,
    /// The full sentence printed once the dux has saved the change.
    success: String,
}

impl AnsweredChange {
    fn new(
        question: String,
        method: Method,
        path: String,
        body: Option<Value>,
        success: String,
    ) -> Self {
        Self {
            question,
            method,
            path,
            body,
            success,
        }
    }
}

/// How often a create refused for another create that named no operation is sent again.
const CREATE_RETRY_PAUSE: Duration = Duration::from_millis(500);

/// Send a planned change and, unless `wait` is `None`, wait for its outcome. A finished change
/// prints its sentence, each part, then the ids it created, last; with no wait, the operation's id,
/// with a change that says how it started saying so on stderr.
///
/// A create refused only because another create is running waits for that one and is sent again,
/// all within the one `wait`, saying so on stderr; with no wait it is refused like any other change.
///
/// # Errors
///
/// Fails when the dux cannot be reached, refuses the change, or the change fails, does only part of
/// its work, or is still running when `wait` runs out.
pub fn perform(
    client: &Client,
    planned: &Planned,
    wait: Option<Duration>,
) -> Result<String, CliError> {
    let deadline = wait.map(wait::deadline_after);
    let record = match client.try_change(planned.method, &planned.path, planned.body.clone(), None)
    {
        Ok(record) => record,
        Err(refused) => {
            if refused.changed
                && let Some(stale) = planned.stale
            {
                return Err(stale.refusal());
            }
            match deadline {
                Some(deadline) if refused.reason == Some(Reason::CreateInFlight) => {
                    retry_after_other_create(client, planned, refused, deadline)?
                }
                _ => return Err(refused.error),
            }
        }
    };
    let Some(deadline) = deadline else {
        return match &planned.started {
            Some(_) if record.state.is_final() => report(&record),
            Some(started) => {
                let _ = writeln!(std::io::stderr().lock(), "{started}");
                Ok(format!("{}\n", record.id))
            }
            None => Ok(format!("{}\n", record.id)),
        };
    };
    let record = client.wait(record, deadline.saturating_duration_since(Instant::now()))?;
    let reported = report(&record)?;
    if record.state == RecordState::Succeeded
        && let Some(success) = &planned.success
    {
        return Ok(success.clone());
    }
    Ok(reported)
}

/// Send a change the dux answers only once it has made it, and print the
/// sentence its 200 answer stands for.
///
/// # Errors
///
/// Fails when the dux cannot be reached, refuses the change, or stopped
/// answering about a change that may already be saved.
pub fn perform_answered(
    client: &Client,
    change: &AnsweredChange,
    wait: Duration,
) -> Result<String, CliError> {
    let reply = client.send(super::transport::Request {
        method: change.method,
        path: change.path.clone(),
        body: change
            .body
            .as_ref()
            .map(|json| json.to_string().into_bytes()),
        bearer: None,
        timeout: None,
    })?;
    if reply.status == 200 {
        return Ok(format!("{}\n", change.success));
    }
    if reply.status == 202 {
        return still_writing(client, change, &reply, wait);
    }
    Err(client
        .unexpected_change_reply(&reply)
        .unwrap_or_else(|| client.refusal(&reply)))
}

/// A change the dux took and was still writing to `config.toml` when it answered:
/// wait up to `wait` for the record the reply names, then answer how it ended.
fn still_writing(
    client: &Client,
    change: &AnsweredChange,
    reply: &super::transport::Response,
    wait: Duration,
) -> Result<String, CliError> {
    let (not_tried, record) = wait_for_the_write(client, reply, wait)?;
    if record.state == RecordState::Succeeded && not_tried.is_empty() {
        return Ok(format!("{}\n", change.success));
    }
    Err(CliError::new(Exit::Failed, record.message))
}

/// The fields never tried and the operation record of a `202` reply for a
/// write still running, waited for up to `wait`.
///
/// # Errors
///
/// An unknown outcome when the reply names no record or the wait runs out.
pub(crate) fn wait_for_the_write(
    client: &Client,
    reply: &super::transport::Response,
    wait: Duration,
) -> Result<(Vec<String>, OperationRecord), CliError> {
    let operation = (reply.status == 202)
        .then(|| reply.header(super::stated::OPERATION_HEADER))
        .flatten();
    let Some(operation) = operation else {
        return Err(client.error(
            Exit::Unknown,
            "took the change but did not say how to learn whether it was saved, so whether it was \
             is unknown.\nCheck what is set now before running the command again.",
        ));
    };
    let not_tried = super::stated::not_tried(reply);
    let pending = OperationRecord {
        id: operation.to_string(),
        kind: String::new(),
        state: RecordState::Running,
        message: String::new(),
        created: Vec::new(),
        removed: Vec::new(),
        parts: Vec::new(),
        reason: None,
    };
    Ok((not_tried, client.wait(pending, wait)?))
}

/// Wait for the create `refused` named to finish, or, when it named none, send the create
/// again every [`CREATE_RETRY_PAUSE`]; then, with `deadline` still ahead, send it again.
fn retry_after_other_create(
    client: &Client,
    planned: &Planned,
    refused: wait::Refused,
    deadline: Instant,
) -> Result<OperationRecord, CliError> {
    let send = || {
        let left = deadline.saturating_duration_since(Instant::now());
        client.try_change(
            planned.method,
            &planned.path,
            planned.body.clone(),
            Some(left),
        )
    };
    let Some(other) = refused.operation.as_deref() else {
        let _ = writeln!(
            std::io::stderr().lock(),
            "Another agent was being created, so this one waited for it."
        );
        let mut last = refused.error;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(CREATE_RETRY_PAUSE.min(left));
            if Instant::now() >= deadline {
                return Err(last);
            }
            match send() {
                Ok(record) => return Ok(record),
                Err(again) if again.reason == Some(Reason::CreateInFlight) => {
                    last = again.error;
                }
                Err(again) => return Err(again.error),
            }
        }
    };
    let _ = writeln!(
        std::io::stderr().lock(),
        "Another agent was being created (operation {other}), so this one waited for it."
    );
    // Time running out on somebody else's creation leaves this one never started:
    // refused, not of unknown outcome.
    match client.wait_for_other(other, deadline) {
        Err(error) if error.exit == Exit::Unknown => return Err(refused.error),
        other => other?,
    }
    if Instant::now() >= deadline {
        return Err(refused.error);
    }
    send().map_err(|again| again.error)
}

fn report(record: &OperationRecord) -> Result<String, CliError> {
    if record.state != RecordState::Succeeded {
        return wait::outcome(record);
    }
    let mut lines = Vec::new();
    if !record.message.is_empty() {
        lines.push(record.message.clone());
    }
    // The recreated part exists to settle a warning final as partial; on a plain
    // success the message already says it.
    lines.extend(
        record
            .parts
            .iter()
            .filter(|part| part.outcome != "recreated")
            .map(wait::part_line),
    );
    lines.extend(record.created.iter().cloned());
    Ok(lines
        .iter()
        .flat_map(|line| [line.as_str(), "\n"])
        .collect())
}

/// `dux projects add <path>`.
///
/// # Errors
///
/// Fails when `path` cannot be given to the target dux.
pub fn projects_add(
    client: &Client,
    path: &str,
    name: Option<&str>,
    choices: ProjectAddChoices,
    cwd: &Path,
) -> Result<Planned, CliError> {
    let path = output::path_for_target(path, client.remote_name(), cwd)?;
    Ok(Planned::new(
        format!("Add the project at {path}"),
        Method::Post,
        "/api/v1/projects".to_string(),
        Some(json!({
            "path": path,
            "name": name.unwrap_or_default(),
            "checkout_default": choices.checkout_default,
            "init_repo": choices.init_repo,
        })),
    ))
}

/// What a project delete with its worktrees does with each of its agents'
/// worktrees, as the running dux answers after asking git.
#[derive(Default, Deserialize)]
struct DeleteWorktreesPlan {
    #[serde(default)]
    removed: Vec<String>,
    #[serde(default)]
    holding: Vec<String>,
    #[serde(default)]
    holding_others: Vec<String>,
    /// `None` from a dux that does not report them.
    #[serde(default)]
    lost_commits: Option<Vec<LostCommitsReply>>,
}

/// What a project delete loses in commits with one agent's branches, as the
/// running dux answers: the count, or why it could not count.
#[derive(Deserialize)]
struct LostCommitsReply {
    session_id: String,
    count: Option<u32>,
    has_remote_refs: Option<bool>,
    error: Option<String>,
}

impl LostCommitsReply {
    fn answer(&self) -> crate::delete_agent_prose::UnpushedAnswer {
        match (self.count, self.has_remote_refs) {
            (Some(count), Some(has_remote_refs)) => Ok(crate::git::UnpushedCommits {
                count,
                has_remote_refs,
            }),
            _ => Err(self
                .error
                .clone()
                .unwrap_or_else(|| "no count came back".to_string())),
        }
    }
}

/// `dux projects rm <p>`.
///
/// With the worktrees deleted, the worktrees that go and those that stay, each agent's
/// uncommitted files and the commits its branches take with them are noted before the
/// question, in the delete dialogs' words; a count that fails is noted, not a reason to stop
/// the removal.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single project.
pub fn projects_rm(
    client: &Client,
    query: &str,
    worktrees: Worktrees,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    let delete_worktrees = worktrees.deleted();
    let agents = if delete_worktrees {
        agents(client)?
    } else {
        Vec::new()
    };
    // What the delete keeps is git's to say as much as the records': a
    // worktree dux made stays while another worktree is inside it.
    let plan: DeleteWorktreesPlan = if delete_worktrees {
        client.get_json(&format!(
            "/api/v1/projects/{}/delete-worktrees",
            segment(&project.id)
        ))?
    } else {
        DeleteWorktreesPlan::default()
    };
    let question = if !delete_worktrees {
        format!(
            "Remove project {} (its agents' worktrees stay on disk)",
            project.name
        )
    } else if stays(&project.id, &agents, &plan).is_empty() {
        format!(
            "Remove project {} and delete its agents and their worktrees",
            project.name
        )
    } else {
        // A worktree the delete keeps: the question never says it goes.
        format!(
            "Remove project {} and delete its agents and the worktrees dux made for them",
            project.name
        )
    };
    let mut planned = Planned::new(
        question,
        Method::Delete,
        format!(
            "/api/v1/projects/{}?delete_worktrees={delete_worktrees}",
            segment(&project.id)
        ),
        None,
    )
    .forced(if_attached);
    if delete_worktrees {
        planned.notice = delete_notice(client, &project.id, &agents, &plan);
    }
    Ok(planned)
}

/// The sentences that say which of `project_id`'s agents' worktrees a delete
/// with its worktrees keeps, and why, by `plan`.
fn stays(project_id: &str, agents: &[Agent], plan: &DeleteWorktreesPlan) -> Vec<String> {
    let persons: Vec<String> = agents
        .iter()
        .filter_map(|agent| match &agent.workspace {
            Workspace::External {
                project_id: owned,
                worktree_label,
                ..
            } if owned == project_id => Some(worktree_label.clone()),
            Workspace::Managed { .. } | Workspace::Folder { .. } | Workspace::External { .. } => {
                None
            }
        })
        .collect();
    let mut kept = Vec::new();
    if !persons.is_empty() {
        kept.push(format!(
            "{}.",
            crate::project_prose::persons_worktrees_stay_prose(&persons, "The ").plain()
        ));
    }
    for (paths, one, many) in [
        (&plan.holding, "holds one you made", "hold ones you made"),
        (
            &plan.holding_others,
            "holds another worktree",
            "hold other worktrees",
        ),
    ] {
        match labels(agents, paths).as_slice() {
            [] => {}
            [path] => kept.push(format!("The worktree at {path}, which {one}, stays.")),
            paths => kept.push(format!(
                "The worktrees at {}, which {many}, stay.",
                paths.join(", ")
            )),
        }
    }
    kept
}

/// `paths`, worktrees of agents the dux listed, each as the screens show it:
/// shortened against the dux's home directory, as the agent's label says.
fn labels(agents: &[Agent], paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            agents
                .iter()
                .find_map(|agent| match &agent.workspace {
                    Workspace::Managed {
                        worktree_path,
                        worktree_label: Some(label),
                        ..
                    } if worktree_path == path => Some(label.clone()),
                    Workspace::Managed { .. }
                    | Workspace::Folder { .. }
                    | Workspace::External { .. } => None,
                })
                .unwrap_or_else(|| path.clone())
        })
        .collect()
}

/// What `dux projects rm --delete-worktrees` says before it asks, which
/// `--yes` prints too: the worktrees that go and those that stay, with why,
/// then each agent's uncommitted files and the commits its branches take with
/// them; `None` when there is nothing to say.
fn delete_notice(
    client: &Client,
    project_id: &str,
    agents: &[Agent],
    plan: &DeleteWorktreesPlan,
) -> Option<String> {
    let mut notes: Vec<String> = Vec::new();
    match labels(agents, &plan.removed).as_slice() {
        [] => {}
        [path] => notes.push(format!("The worktree at {path} is deleted.")),
        [rest @ .., last] => notes.push(format!(
            "The worktrees at {} and {last} are deleted.",
            rest.join(", ")
        )),
    }
    notes.extend(stays(project_id, agents, plan));
    notes.extend(
        agents
            .iter()
            .filter(|agent| {
                agent.workspace.is_managed()
                    && agent.workspace.belongs_to_project(project_id)
                    && plan.removed.iter().any(|path| path == agent.directory())
            })
            .filter_map(|agent| {
                uncommitted_note(&agent.name(), &read_uncommitted_files(client, agent))
            }),
    );
    match &plan.lost_commits {
        Some(lost_commits) => notes.extend(lost_commits.iter().filter_map(|lost| {
            let name = agents
                .iter()
                .find(|agent| agent.id == lost.session_id)
                .map_or_else(|| lost.session_id.clone(), Agent::name);
            crate::project_prose::project_lost_commits_prose(&name, &lost.answer())
                .map(|prose| prose.plain())
        })),
        // Only a worktree dux made takes an agent's branches with it.
        None if !plan.removed.is_empty() => notes.push(
            "The count of the commits that go with the agents' branches is not available from \
             this dux, which does not report it; check the agents' branches before deleting the \
             project."
                .to_string(),
        ),
        None => {}
    }
    (!notes.is_empty()).then(|| notes.join("\n"))
}

/// `dux projects set-base <p> <branch>`: switch the project's folder to
/// `branch` and make it the base new agents start from.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// project, `branch` is empty, or the project's folder is gone.
pub fn projects_set_base(
    client: &Client,
    query: &str,
    branch: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(CliError::new(
            Exit::Usage,
            format!("Name the branch to switch project {} to.", project.name),
        ));
    }
    if project.path_missing {
        return Err(CliError::new(
            Exit::Failed,
            format!(
                "Project {}'s folder {} is gone, so there is no checkout to switch to another \
                 branch. Put the folder back, or remove the project.",
                project.name, project.path
            ),
        ));
    }
    Ok(Planned::new(
        format!(
            "Switch project {}'s folder {} to branch {branch}, and make {branch} the branch its \
             new agents start from",
            project.name, project.path
        ),
        Method::Post,
        format!("/api/v1/projects/{}/base-branch", segment(&project.id)),
        Some(json!({ "branch": branch })),
    )
    .forced(if_attached))
}

/// What `dux projects set` changes: `None` leaves a setting alone, `Some(None)`
/// clears it to inherit the global setting, and `Some(Some(value))` sets it.
#[derive(Debug, Default)]
pub struct ProjectChanges {
    /// The provider new agents run.
    pub provider: Option<Option<String>>,
    /// Whether its agents reopen when dux starts.
    pub auto_reopen: Option<bool>,
    /// The command run in each new agent worktree.
    pub startup_command: Option<Option<String>>,
}

/// `dux projects set <p>`: the project settings the dux saves before it
/// answers, so a multi-field request can name the ones it did and did not save.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// project, or the provider named is not configured.
pub fn projects_set(
    client: &Client,
    query: &str,
    changes: &ProjectChanges,
) -> Result<AnsweredChange, CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    if let Some(Some(provider)) = &changes.provider {
        check_provider(client, provider)?;
    }
    let name = project.name.clone();
    let mut body = serde_json::Map::new();
    let mut asks = Vec::new();
    let mut says = Vec::new();
    match &changes.provider {
        Some(Some(provider)) => {
            body.insert("provider".into(), json!(provider));
            asks.push(format!(
                "set project {name}'s default provider to {provider}"
            ));
            says.push(format!(
                "Project {name} now uses {provider} for new agents."
            ));
        }
        Some(None) => {
            body.insert("provider".into(), Value::Null);
            asks.push(format!(
                "make project {name} use the global default provider"
            ));
            says.push(format!(
                "Project {name} now uses the global default provider for new agents."
            ));
        }
        None => {}
    }
    if let Some(open) = changes.auto_reopen {
        body.insert("auto_reopen_agents".into(), json!(open));
        if open {
            asks.push(format!(
                "allow project {name}'s agents to reopen when dux starts"
            ));
            says.push(format!(
                "Startup auto-reopen is now enabled for project {name}. Its agents come back \
                 only if the global auto-reopen setting is on, and then only those that allow it \
                 and were running when dux stopped."
            ));
        } else {
            asks.push(format!(
                "stop project {name} reopening its agents when dux starts"
            ));
            says.push(format!(
                "Startup auto-reopen is now disabled for project {name}, so its agents will not \
                 come back when dux starts."
            ));
        }
    }
    match &changes.startup_command {
        Some(Some(command)) => {
            if command.trim().is_empty() {
                return Err(CliError::new(
                    Exit::Usage,
                    "A startup command cannot be blank. Use --no-startup-command to clear it.",
                ));
            }
            body.insert("startup_command".into(), json!(command));
            asks.push(format!("set project {name}'s startup command"));
            says.push(format!(
                "Project {name} now runs its startup command in new worktrees."
            ));
        }
        Some(None) => {
            body.insert("startup_command".into(), Value::Null);
            asks.push(format!("clear project {name}'s startup command"));
            says.push(format!(
                "Project {name} now runs no startup command in new worktrees."
            ));
        }
        None => {}
    }
    Ok(AnsweredChange::new(
        sentence_start(&asks.join(" and ")),
        Method::Patch,
        format!("/api/v1/projects/{}", segment(&project.id)),
        Some(Value::Object(body)),
        says.join(" "),
    ))
}

/// How `dux agents add` makes its agent.
#[derive(Debug)]
pub enum NewAgent {
    /// A new branch and worktree in a project.
    Branch {
        /// The project, by id or name.
        project: String,
        /// Whether to attach to a branch of that name that already exists.
        existing_branch: bool,
        /// Whether the project checkout's uncommitted changes are copied into the new worktree.
        copy_uncommitted: bool,
    },
    /// From a pull request of a project. `review_copy` agrees to a review copy
    /// of it when the pull request's own branch cannot be used as it is.
    PullRequest {
        /// The project, by id or name.
        project: String,
        /// The pull request reference as typed.
        reference: String,
        /// Whether a review copy is agreed to.
        review_copy: ReviewCopy,
    },
    /// From a pull request named by address or `owner/repo#123`, in the project that has its
    /// repository, or in a new one cloned (or added from the checkout at `path`) when none does.
    PullRequestAnywhere {
        /// The pull request's address or `owner/repo#123`.
        reference: String,
        /// A folder holding a checkout of the repository, or `None` to clone one.
        path: Option<String>,
        /// Whether a review copy is agreed to.
        review_copy: ReviewCopy,
    },
    /// From a worktree a project already has.
    Worktree {
        /// The project, by id or name.
        project: String,
        /// The worktree's path.
        path: String,
    },
    /// A copy of another agent's worktree.
    Fork {
        /// The agent whose worktree is copied, by id or name.
        agent: String,
    },
    /// In a folder of the user's own, with no project.
    Standalone {
        /// The folder to run in.
        folder: String,
        /// The provider to launch, or `None` for the global default.
        provider: Option<String>,
    },
    /// In a new folder dux creates for it, named after the agent, with no
    /// project.
    StandaloneNewFolder {
        /// The provider to launch, or `None` for the global default.
        provider: Option<String>,
    },
}

/// `dux agents add`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, a project or agent named names no single one,
/// or a path cannot be given to the target dux.
pub fn agents_add(
    client: &Client,
    how: NewAgent,
    name: Option<&str>,
    cwd: &Path,
) -> Result<Planned, CliError> {
    let name = name.unwrap_or_default();
    let called = if name.is_empty() {
        "an agent".to_string()
    } else {
        format!("agent {name}")
    };
    let project_id = |query: &str| -> Result<(String, String), CliError> {
        let projects = projects(client)?;
        let project = find_project(&projects, query)?;
        Ok((project.id.clone(), project.name.clone()))
    };
    let (question, body) = match how {
        NewAgent::Branch {
            project,
            existing_branch,
            copy_uncommitted,
        } => {
            let (id, project) = project_id(&project)?;
            (
                format!("Create {called} in project {project}"),
                json!({
                    "kind": "new",
                    "project_id": id,
                    "name": name,
                    "use_existing_branch": existing_branch,
                    "copy_uncommitted_changes": copy_uncommitted,
                }),
            )
        }
        NewAgent::PullRequest {
            project,
            reference,
            review_copy,
        } => {
            let (id, project) = project_id(&project)?;
            pull_request_in_project(&id, &project, &called, &reference, name, review_copy)
        }
        NewAgent::PullRequestAnywhere {
            reference,
            path,
            review_copy,
        } => {
            return pull_request_anywhere(
                client,
                &reference,
                path.as_deref(),
                review_copy,
                name,
                &called,
                cwd,
            );
        }
        NewAgent::Worktree { project, path } => {
            let (id, project) = project_id(&project)?;
            let path = output::path_for_target(&path, client.remote_name(), cwd)?;
            (
                format!("Create {called} on the worktree {path} of project {project}"),
                json!({
                    "kind": "from_worktree",
                    "project_id": id,
                    "worktree_path": path,
                    "name": name,
                }),
            )
        }
        NewAgent::Fork { agent } => {
            let source = find_agent(client, &agent)?;
            (
                format!("Fork agent {} into {called}", source.name()),
                json!({ "kind": "fork", "session_id": source.id, "name": name }),
            )
        }
        NewAgent::StandaloneNewFolder { provider } => (
            format!("Create {called} in a new folder dux creates for it"),
            json!({
                "kind": "standalone_new_folder",
                "name": name,
                "provider": provider,
            }),
        ),
        NewAgent::Standalone { folder, provider } => {
            let folder = output::path_for_target(&folder, client.remote_name(), cwd)?;
            (
                format!("Create {called} in the folder {folder}"),
                json!({
                    "kind": "standalone",
                    "folder": folder,
                    "name": name,
                    "provider": provider,
                }),
            )
        }
    };
    Ok(Planned::new(
        question,
        Method::Post,
        "/api/v1/sessions".to_string(),
        Some(body),
    ))
}

/// The question and request for an agent from a pull request of a project
/// dux already has.
fn pull_request_in_project(
    id: &str,
    project: &str,
    called: &str,
    reference: &str,
    name: &str,
    review_copy: ReviewCopy,
) -> (String, Value) {
    (
        format!("Create {called} from pull request {reference} in project {project}"),
        json!({
            "kind": "from_pr",
            "project_id": id,
            "pr": reference,
            "name": name,
            "review_copy": review_copy.agreed(),
            // This client agrees with a flag, so a refusal names it.
            "review_copy_by_flag": true,
        }),
    )
}

/// A pull request number on its own, which names no repository.
fn is_bare_number(reference: &str) -> bool {
    let digits = reference.trim().trim_start_matches('#');
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

#[derive(Deserialize)]
struct ResolvedReference {
    repository: Option<String>,
    #[serde(default)]
    projects: Vec<ResolvedProject>,
    #[serde(default)]
    uninspected_summary: Option<String>,
    #[serde(default)]
    clone: Option<CloneOffer>,
    #[serde(default)]
    clone_unavailable: Option<String>,
}

#[derive(Deserialize)]
struct ResolvedProject {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct CloneOffer {
    address: String,
    host: String,
    owner_repo: String,
    number: u64,
    head_branch: String,
    #[serde(default)]
    head_oid: Option<String>,
    review_copy: ReviewCopyOutlook,
}

#[derive(Deserialize)]
struct FolderCheck {
    state: String,
    path: String,
    #[serde(default)]
    review_copy: Option<ReviewCopyOutlook>,
}

/// POST `body` to `path` and read the 200 answer. A 400 is the command's
/// refusal with the server's sentence; anything else is the usual error.
fn post_for_answer<T: serde::de::DeserializeOwned>(
    client: &Client,
    path: &str,
    body: &Value,
) -> Result<T, CliError> {
    let reply = client.send(super::transport::Request {
        method: Method::Post,
        path: path.to_string(),
        body: Some(body.to_string().into_bytes()),
        bearer: None,
        timeout: None,
    })?;
    if reply.status == 200 {
        return client.parse(&reply);
    }
    if super::stated::Answered::read(&reply)
        .is_some_and(|answered| answered.reason == Reason::Invalid)
    {
        return Err(CliError::new(
            Exit::Refused,
            if client.remote_name().is_some() {
                super::connect::reply_sentence(&reply)
            } else {
                super::connect::local_reply_sentence(&reply)
            },
        ));
    }
    Err(client.refusal(&reply))
}

/// `dux agents add --from-pr <reference>` with no project: the project that has the repository,
/// or the clone (or add of an existing checkout) that makes one.
fn pull_request_anywhere(
    client: &Client,
    reference: &str,
    path: Option<&str>,
    review_copy: ReviewCopy,
    name: &str,
    called: &str,
    cwd: &Path,
) -> Result<Planned, CliError> {
    if is_bare_number(reference) {
        return Err(CliError::new(
            Exit::Refused,
            "A pull request number on its own does not say which repository it is in. Pass a \
             link or owner/repo#123, or add --project to choose one.",
        ));
    }
    let resolved: ResolvedReference = post_for_answer(
        client,
        "/api/v1/pull-requests/resolve",
        &json!({ "reference": reference }),
    )?;
    let repository = resolved
        .repository
        .clone()
        .unwrap_or_else(|| reference.to_string());
    match resolved.projects.as_slice() {
        [project] => {
            return plan_in_project(
                client,
                project,
                &repository,
                ProjectAsk {
                    reference,
                    path,
                    review_copy,
                    name,
                    called,
                    cwd,
                },
            );
        }
        [] => {}
        several => {
            let names: Vec<&str> = several.iter().map(|p| p.name.as_str()).collect();
            return Err(CliError::new(
                Exit::Refused,
                format!(
                    "{repository} is checked out in more than one project ({}); add --project \
                     to choose one.",
                    names.join(", ")
                ),
            ));
        }
    }
    let Some(offer) = resolved.clone else {
        return Err(no_project_refusal(
            resolved.uninspected_summary.as_deref(),
            resolved.clone_unavailable.as_deref(),
            &repository,
        ));
    };

    let checked = check_clone_folder(client, &offer, &clone_folder(client, &offer, path, cwd)?)?;
    let adding = checked.state == "checkout";

    let typed = name.trim();
    let refusal_ending = if adding {
        "Nothing was added."
    } else {
        "Nothing was cloned."
    };
    let outlook = clone_review_copy_outlook(&offer, &checked, typed);
    let mut notices = Vec::new();
    if !adding && let Some(summary) = &resolved.uninspected_summary {
        notices.push(format!(
            "dux could not find a checked project for {repository}. dux could not check every \
             project ({summary}), so one of them may already be a checkout of it. dux will \
             clone it, add it as a project, and create the agent from pull request #{}.",
            offer.number
        ));
    }
    refuse_or_note_review_copy(outlook, review_copy, refusal_ending, &mut notices)?;
    let notice = (!notices.is_empty()).then(|| notices.join("\n"));

    let question = clone_question(&offer, &checked, called, reference);
    let mut body = json!({
        "path": checked.path,
        "pull_request": {
            "host": offer.host,
            "owner_repo": offer.owner_repo,
            "number": offer.number,
        },
        "add_existing": adding,
        "review_copy": review_copy.agreed(),
        // This client agrees with a flag, so a refusal names it.
        "review_copy_by_flag": !review_copy.agreed(),
    });
    if !typed.is_empty() {
        body["agent_name"] = json!(typed);
    }
    let mut planned = Planned::new(
        question,
        Method::Post,
        "/api/v1/projects".to_string(),
        Some(body),
    );
    planned.notice = notice;
    Ok(planned)
}

/// What the server makes of `folder` as the destination of a clone for
/// `offer`: free, or already a checkout of the repository.
fn check_clone_folder(
    client: &Client,
    offer: &CloneOffer,
    folder: &str,
) -> Result<FolderCheck, CliError> {
    let mut check = json!({
        "path": folder,
        "host": offer.host,
        "owner_repo": offer.owner_repo,
        "number": offer.number,
        "head_branch": offer.head_branch,
    });
    if let Some(oid) = &offer.head_oid {
        check["head_oid"] = json!(oid);
    }
    post_for_answer(client, "/api/v1/pull-requests/clone-destination", &check)
}

/// Whether the agent named `typed` (the branch's name when empty) needs a review copy. The offer's
/// and the checkout's answers hold only for that name; an add under another leaves it to the server.
fn clone_review_copy_outlook(
    offer: &CloneOffer,
    checked: &FolderCheck,
    typed: &str,
) -> ReviewCopyOutlook {
    let adding = checked.state == "checkout";
    if typed.is_empty() || typed == offer.head_branch {
        if adding {
            checked
                .review_copy
                .clone()
                .unwrap_or(ReviewCopyOutlook::Unknown)
        } else {
            offer.review_copy.clone()
        }
    } else if adding {
        ReviewCopyOutlook::NotNeeded
    } else {
        crate::agent_job::typed_copy_review_outlook(&offer.head_branch, typed, offer.number)
            .unwrap_or(ReviewCopyOutlook::NotNeeded)
    }
}

fn clone_question(
    offer: &CloneOffer,
    checked: &FolderCheck,
    called: &str,
    reference: &str,
) -> String {
    if checked.state == "checkout" {
        format!(
            "Add the folder {} as a project and create {called} from pull request {reference}",
            checked.path
        )
    } else {
        format!(
            "Clone {} into {} and create {called} from pull request {reference}",
            offer.address, checked.path
        )
    }
}

/// What `dux agents add --from-pr` asked for, beside where it goes.
#[derive(Clone, Copy)]
struct ProjectAsk<'a> {
    /// The pull request, as typed.
    reference: &'a str,
    /// The folder `--path` names.
    path: Option<&'a str>,
    /// Whether a review copy is agreed to.
    review_copy: ReviewCopy,
    /// The agent's name, as typed.
    name: &'a str,
    /// How the agent is called in the question.
    called: &'a str,
    /// The directory the command runs in.
    cwd: &'a Path,
}

/// [`pull_request_anywhere`] for the one `project` that has `repository`: the
/// agent is created there, and a `--path` to any other folder is refused.
fn plan_in_project(
    client: &Client,
    project: &ResolvedProject,
    repository: &str,
    ask: ProjectAsk<'_>,
) -> Result<Planned, CliError> {
    let ProjectAsk {
        reference,
        path,
        review_copy,
        name,
        called,
        cwd,
    } = ask;
    // Rerunning with the folder the first run used is how a review copy is agreed to afterwards,
    // so the project's own folder is not a different folder.
    let own_folder = match path {
        Some(path) => {
            let typed = output::path_for_target(path, client.remote_name(), cwd)?;
            projects(client)?.iter().any(|p| {
                p.id == project.id && crate::project_browser::same_directory(&p.path, &typed)
            })
        }
        None => false,
    };
    if let Some(path) = path.filter(|_| !own_folder) {
        return Err(CliError::new(
            Exit::Refused,
            format!(
                "{repository} is already a checkout in project {}, so there is nothing \
                 to clone or add at {path}. Drop --path to create the agent in that \
                 project.",
                project.name
            ),
        ));
    }
    let (question, body) = pull_request_in_project(
        &project.id,
        &project.name,
        called,
        reference,
        name,
        review_copy,
    );
    Ok(Planned::new(
        question,
        Method::Post,
        "/api/v1/sessions".to_string(),
        Some(body),
    ))
}

/// The refusal when no project has `repository` and the server offers no clone, with the reasons
/// it could not check every project and could not offer one.
fn no_project_refusal(
    uninspected_summary: Option<&str>,
    clone_unavailable: Option<&str>,
    repository: &str,
) -> CliError {
    let mut sentence = match uninspected_summary {
        Some(summary) => format!(
            "No project dux could check is a checkout of {repository}, and dux could not \
             check every project ({summary})."
        ),
        None => format!("No project in dux is a checkout of {repository}."),
    };
    if let Some(why) = clone_unavailable {
        let why = why.trim_end();
        let stop = if why.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        let _ = write!(
            sentence,
            " dux could not look the pull request up to offer a clone: {why}{stop}"
        );
    }
    sentence.push_str(" Add --project to choose one.");
    CliError::new(Exit::Refused, sentence)
}

/// The folder a clone for `offer` goes into: the one `path` names, or one
/// named after the repository in the folder the server browses from.
fn clone_folder(
    client: &Client,
    offer: &CloneOffer,
    path: Option<&str>,
    cwd: &Path,
) -> Result<String, CliError> {
    Ok(if let Some(path) = path {
        output::path_for_target(path, client.remote_name(), cwd)?
    } else {
        #[derive(Deserialize)]
        struct Browse {
            path: String,
        }
        let start: Browse = client.get_json("/api/v1/browse")?;
        // The offer's address is one dux built, exactly `owner/repo` on its
        // host, so no host reading can cut it and `github.com` alone will do.
        let dir = crate::clone_project::clone_dir_name(
            &offer.address,
            &crate::gh::GithubHosts::github_com_only(),
        )
        .unwrap_or_else(|| {
            offer
                .owner_repo
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string()
        });
        format!("{}/{dir}", start.path.trim_end_matches('/'))
    })
}

/// Refuse a pull request whose agent needs a review copy not agreed to, or one no free name fits;
/// an agreed copy's warning joins `notices`, and `refusal_ending` ends each refusal.
fn refuse_or_note_review_copy(
    outlook: ReviewCopyOutlook,
    review_copy: ReviewCopy,
    refusal_ending: &str,
    notices: &mut Vec<String>,
) -> Result<(), CliError> {
    match outlook {
        ReviewCopyOutlook::NoFreeName { message, .. } => {
            return Err(CliError::new(
                Exit::Refused,
                format!("{} {refusal_ending}", Prose::from_segments(message).plain()),
            ));
        }
        ReviewCopyOutlook::Needed { warning, .. } => {
            let warning = Prose::from_segments(warning).plain();
            if !review_copy.agreed() {
                return Err(CliError::new(
                    Exit::Refused,
                    format!(
                        "{warning}{} {refusal_ending}",
                        crate::agent_job::review_copy_how(
                            crate::agent_job::AgreementChannel::CommandLineFlag
                        )
                    ),
                ));
            }
            notices.push(warning);
        }
        ReviewCopyOutlook::NotNeeded | ReviewCopyOutlook::Unknown => {}
    }
    Ok(())
}

/// What `branch-unpushed` answers: the branches a delete would offer, each
/// pinned to the commit it points at, and what ticking each box loses.
#[derive(Deserialize)]
struct BranchOfferReply {
    #[serde(default)]
    current_name: String,
    current: Option<crate::branch_history::OfferedBranch>,
    #[serde(default)]
    current_unpushed: Option<crate::git::UnpushedCommits>,
    #[serde(default)]
    current_unpushed_error: Option<String>,
    others: Vec<crate::branch_history::OfferedBranch>,
    #[serde(default)]
    others_unpushed: Option<crate::git::UnpushedCommits>,
    #[serde(default)]
    others_unpushed_error: Option<String>,
    #[serde(default)]
    both_unpushed: Option<crate::git::UnpushedCommits>,
    #[serde(default)]
    both_unpushed_error: Option<String>,
    #[serde(default)]
    protected: Vec<String>,
    #[serde(default)]
    uncommitted_files: Option<u32>,
    #[serde(default)]
    uncommitted_files_error: Option<String>,
    #[serde(default)]
    uncommitted_files_unlooked: Option<crate::delete_agent_prose::NotLooked>,
}

/// A count as the server answered it, or why it could not count.
fn count_answer(
    count: Option<crate::git::UnpushedCommits>,
    error: Option<&String>,
) -> crate::delete_agent_prose::UnpushedAnswer {
    count.ok_or_else(|| {
        error
            .cloned()
            .unwrap_or_else(|| "no count came back".to_string())
    })
}

impl BranchOfferReply {
    /// The first box's default, as the dialogs show it.
    fn current_default(&self) -> bool {
        self.current.as_ref().is_some_and(|current| {
            matches!(
                current.origin,
                crate::branch_history::BranchOrigin::Dux
                    | crate::branch_history::BranchOrigin::After
            )
        })
    }

    /// The second box's default, as the dialogs show it.
    fn others_default(&self) -> bool {
        !self.others.is_empty() && self.others.iter().all(|other| other.origin.is_duxs())
    }

    /// The offer the dialogs read, so the command line asks it the same
    /// questions they do.
    fn offer(&self) -> crate::branch_history::BranchOffer {
        crate::branch_history::BranchOffer {
            current_name: self.current_name.clone(),
            current: self.current.clone(),
            current_unpushed: count_answer(
                self.current_unpushed,
                self.current_unpushed_error.as_ref(),
            ),
            others: self.others.clone(),
            others_unpushed: count_answer(
                self.others_unpushed,
                self.others_unpushed_error.as_ref(),
            ),
            both_unpushed: count_answer(self.both_unpushed, self.both_unpushed_error.as_ref()),
            protected: self.protected.clone(),
            newly_seen: Vec::new(),
            uncommitted_files: self.uncommitted_files(),
        }
    }

    /// How many files in the worktree are not committed, or why the server
    /// could not say.
    fn uncommitted_files(&self) -> crate::delete_agent_prose::UncommittedAnswer {
        uncommitted_answer(
            self.uncommitted_files,
            self.uncommitted_files_error.as_ref(),
            self.uncommitted_files_unlooked.as_ref(),
        )
    }
}

/// What `uncommitted-files` answers: the worktree's file count alone, read
/// without touching any branch.
#[derive(Deserialize)]
struct UncommittedReply {
    #[serde(default, rename = "uncommitted_files")]
    count: Option<u32>,
    #[serde(default, rename = "uncommitted_files_error")]
    error: Option<String>,
    #[serde(default, rename = "uncommitted_files_unlooked")]
    unlooked: Option<crate::delete_agent_prose::NotLooked>,
}

impl UncommittedReply {
    /// The file count the server answered, or why it did not count.
    fn answer(&self) -> crate::delete_agent_prose::UncommittedAnswer {
        uncommitted_answer(self.count, self.error.as_ref(), self.unlooked.as_ref())
    }
}

/// A file count as the server answered it, or why it did not count.
fn uncommitted_answer(
    count: Option<u32>,
    error: Option<&String>,
    unlooked: Option<&crate::delete_agent_prose::NotLooked>,
) -> crate::delete_agent_prose::UncommittedAnswer {
    count.ok_or_else(|| match unlooked {
        Some(unlooked) => crate::delete_agent_prose::NotCounted::NotLooked(unlooked.clone()),
        None => error
            .cloned()
            .unwrap_or_else(|| "no count came back".to_string())
            .into(),
    })
}

/// Test builds only: the uncommitted-files answer the command line reads from `body`, an answer
/// of the server's `uncommitted-files` route.
///
/// # Errors
///
/// Why the server did not count, as the command line reads it.
///
/// # Panics
///
/// Panics when `body` is not such an answer.
#[cfg(any(test, feature = "test-support"))]
pub fn uncommitted_files_reply_for_tests(
    body: &str,
) -> crate::delete_agent_prose::UncommittedAnswer {
    let reply: UncommittedReply = serde_json::from_str(body).expect("an uncommitted-files answer");
    reply.answer()
}

/// Test builds only: the uncommitted-files answer the command line reads from `body`, an answer
/// of the server's `branch-unpushed` route.
///
/// # Errors
///
/// Why the server did not count, as the command line reads it.
///
/// # Panics
///
/// Panics when `body` is not such an answer.
#[cfg(any(test, feature = "test-support"))]
pub fn branch_offer_uncommitted_files_for_tests(
    body: &str,
) -> crate::delete_agent_prose::UncommittedAnswer {
    serde_json::from_str::<BranchOfferReply>(body)
        .expect("a branch-unpushed answer")
        .uncommitted_files()
}

/// How many files in `agent`'s worktree are not committed, without reading or recording any branch;
/// a refused read comes back as the reason dux could not look, not as an error.
fn read_uncommitted_files(
    client: &Client,
    agent: &Agent,
) -> crate::delete_agent_prose::UncommittedAnswer {
    client
        .get_json::<UncommittedReply>(&format!(
            "/api/v1/sessions/{}/uncommitted-files",
            segment(&agent.id)
        ))
        .map_or_else(|error| Err(error.message.into()), |reply| reply.answer())
}

/// The delete dialogs' line about the files a worktree removal deletes with
/// the folder, for `agent`; `None` when every file is committed.
fn uncommitted_note(
    agent: &str,
    answer: &crate::delete_agent_prose::UncommittedAnswer,
) -> Option<String> {
    crate::delete_agent_prose::worktree_files_prose(agent, answer).map(|prose| prose.plain())
}

/// Which boxes git could not count (`[first, second]`) and the sentence the
/// dialogs show for them, `None` when it counted every offered box.
fn uncounted_boxes(offer: &BranchOfferReply) -> Option<([bool; 2], String)> {
    let offer = offer.offer();
    let [current, others] = offer.count_failures();
    if current.is_none() && others.is_none() {
        return None;
    }
    let current_name = offer.current.as_ref().map(|current| current.name.as_str());
    let others_names: Vec<&str> = offer.others.iter().map(|o| o.name.as_str()).collect();
    let sentence = crate::delete_agent_prose::branches_checked_prose(
        current_name,
        &offer.current_unpushed,
        &others_names,
        &offer.others_unpushed,
        &offer.both_unpushed,
    )
    .err()
    .unwrap_or_else(|| {
        let offered: Vec<&str> = current_name
            .into_iter()
            .chain(others_names.clone())
            .collect();
        crate::delete_agent_prose::unpushed_count_failure_prose(
            &offered,
            current.or(others).unwrap_or_default(),
        )
    })
    .plain();
    Some(([current.is_some(), others.is_some()], sentence))
}

/// One box over `branches` with its answer: a ticked box pins every branch
/// to the commit the offer read, and either way it says what it showed.
fn box_over(
    branches: &[&crate::branch_history::OfferedBranch],
    state: crate::delete_agent_prose::BoxState,
) -> crate::branch_history::BoxWire {
    let delete = state == crate::delete_agent_prose::BoxState::Ticked;
    crate::branch_history::BoxWire {
        delete,
        branches: if delete {
            branches
                .iter()
                .map(|branch| crate::branch_history::PinnedBranch {
                    name: branch.name.clone(),
                    oid: branch.oid.clone(),
                })
                .collect()
        } else {
            Vec::new()
        },
        unchecked: None,
        offered: branches.iter().map(|branch| branch.name.clone()).collect(),
    }
}

fn failed_check() -> crate::branch_history::BoxWire {
    crate::branch_history::BoxWire {
        unchecked: Some(crate::branch_history::Unchecked::Failed),
        ..crate::branch_history::BoxWire::default()
    }
}

fn not_offered() -> crate::branch_history::BoxWire {
    crate::branch_history::BoxWire {
        unchecked: Some(crate::branch_history::Unchecked::NotOffered),
        ..crate::branch_history::BoxWire::default()
    }
}

/// Both boxes' answers for a delete that deletes a branch, as the dialogs would send them (a box
/// no flag named at its default), with the question and notice that say what becomes of each branch.
struct BranchAnswersPlan {
    answers: crate::branch_history::BranchAnswersWire,
    question: String,
    notice: Option<String>,
}

/// What deleting the branches the two answers tick loses, as the line before the question, from the
/// count for exactly that tick combination; `None` when nothing is ticked or no commit is lost.
fn loss_note(
    offer: &BranchOfferReply,
    current: &crate::branch_history::BoxWire,
    others: &crate::branch_history::BoxWire,
) -> Option<String> {
    let mut deleted: Vec<&str> = Vec::new();
    if current.delete {
        deleted.extend(offer.current.iter().map(|current| current.name.as_str()));
    }
    if others.delete {
        deleted.extend(offer.others.iter().map(|other| other.name.as_str()));
    }
    let lost = match (current.delete, others.delete) {
        (true, true) => count_answer(offer.both_unpushed, offer.both_unpushed_error.as_ref()),
        (true, false) => count_answer(
            offer.current_unpushed,
            offer.current_unpushed_error.as_ref(),
        ),
        (false, true) => count_answer(offer.others_unpushed, offer.others_unpushed_error.as_ref()),
        (false, false) => return None,
    };
    crate::delete_agent_prose::branch_loss_prose(&deleted, &lost).map(|prose| prose.plain())
}

/// Which boxes git could not count (`[first, second]`). Each keeps its branches and `notes` gains the
/// dialogs' sentence for it; a flag asking to delete such a box's branches is refused with it.
fn uncounted_answers(
    offer: &BranchOfferReply,
    delete_branch: Option<bool>,
    delete_other_branches: Option<bool>,
    notes: &mut Vec<String>,
) -> Result<[bool; 2], CliError> {
    let Some((uncounted, sentence)) = uncounted_boxes(offer) else {
        return Ok([false; 2]);
    };
    if (uncounted[0] && delete_branch == Some(true))
        || (uncounted[1] && delete_other_branches == Some(true))
    {
        return Err(CliError::new(Exit::Usage, sentence));
    }
    notes.push(sentence);
    Ok(uncounted)
}

fn plan_branch_answers(
    offer: &BranchOfferReply,
    delete_branch: Option<bool>,
    delete_other_branches: Option<bool>,
    agent: &str,
) -> Result<BranchAnswersPlan, CliError> {
    use crate::delete_agent_prose::BoxState;
    let state = |ticked: bool| {
        if ticked {
            BoxState::Ticked
        } else {
            BoxState::Unticked
        }
    };
    let mut question = String::new();
    let mut notes: Vec<String> = Vec::new();
    let uncounted = uncounted_answers(offer, delete_branch, delete_other_branches, &mut notes)?;
    let current_ticked = !uncounted[0] && delete_branch.unwrap_or_else(|| offer.current_default());
    let current = match &offer.current {
        Some(current) => {
            let _ = write!(
                question,
                ", {} its branch {}",
                if current_ticked {
                    "deleting"
                } else {
                    "keeping"
                },
                current.name
            );
            if uncounted[0] {
                failed_check()
            } else {
                box_over(&[current], state(current_ticked))
            }
        }
        None if offer.protected.contains(&offer.current_name) => not_offered(),
        None if delete_branch == Some(true) => {
            return Err(CliError::new(
                Exit::Failed,
                format!(
                    "dux could not read the branch agent {agent} is on, so nothing was deleted"
                ),
            ));
        }
        None => {
            question.push_str(", keeping its branch");
            if !offer.current_name.is_empty() {
                let _ = write!(question, " {}", offer.current_name);
            }
            failed_check()
        }
    };
    let others_ticked =
        !uncounted[1] && delete_other_branches.unwrap_or_else(|| offer.others_default());
    let others = if offer.others.is_empty() {
        if delete_other_branches == Some(true) {
            notes.push("It was on no other branch to delete.".to_string());
        }
        not_offered()
    } else {
        let names: Vec<&str> = offer.others.iter().map(|o| o.name.as_str()).collect();
        let _ = write!(
            question,
            ", {} the other {} it was on: {}",
            if others_ticked { "deleting" } else { "keeping" },
            if names.len() == 1 {
                "branch"
            } else {
                "branches"
            },
            names.join(", ")
        );
        if uncounted[1] {
            failed_check()
        } else {
            let others: Vec<&crate::branch_history::OfferedBranch> = offer.others.iter().collect();
            box_over(&others, state(others_ticked))
        }
    };
    // The project's own branches the agent was on, which the dialogs name as
    // kept too.
    if !offer.protected.is_empty() {
        let _ = write!(
            question,
            ", keeping the project's own {} {}",
            if offer.protected.len() == 1 {
                "branch"
            } else {
                "branches"
            },
            offer.protected.join(", ")
        );
    }
    notes.extend(loss_note(offer, &current, &others));
    Ok(BranchAnswersPlan {
        answers: crate::branch_history::BranchAnswersWire {
            current: Some(current),
            others: Some(others),
        },
        question,
        notice: (!notes.is_empty()).then(|| notes.join(" ")),
    })
}

/// `dux agents rm <a>`. `delete_branch` answers for the branch the worktree is on, and
/// `delete_other_branches` for every other it has been on, as the delete dialogs' two boxes do.
///
/// A branch flag on a managed agent whose worktree goes answers both boxes as the dialogs would, the
/// unnamed one at its default. Without one the server decides: only a branch dux made goes, and only
/// while it can prove it. A deleted worktree's uncommitted files are noted before the question.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, a branch it was asked to delete cannot be read, or it was asked to
/// delete a worktree the person made, its branch, or its folder.
pub fn agents_rm(
    client: &Client,
    query: &str,
    worktree: Worktrees,
    delete_branch: Option<bool>,
    delete_other_branches: Option<bool>,
    delete_folder: Option<bool>,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let delete_worktree = worktree.deleted();
    let agent = find_agent(client, query)?;
    if let Workspace::External {
        branch_name,
        worktree_label,
        ..
    } = &agent.workspace
    {
        let refused = if delete_branch == Some(true) || delete_other_branches == Some(true) {
            Some("--delete-worktree and the branch flags")
        } else if delete_worktree {
            Some("--delete-worktree")
        } else if delete_folder == Some(true) {
            Some("--delete-folder")
        } else {
            None
        };
        if let Some(leave_out) = refused {
            return Err(CliError::new(
                Exit::Usage,
                format!(
                    "dux did not delete agent {}: it runs in {worktree_label}, a worktree you \
                     made on branch {branch_name}. dux did not create that worktree and never \
                     deletes it or its branch. Leave out {leave_out} to delete the agent alone; \
                     the worktree and its branch stay as they are.",
                    agent.name()
                ),
            ));
        }
        return Ok(Planned::new(
            format!(
                "Delete agent {}, keeping its worktree {worktree_label} and its branch \
                 {branch_name}, which you made and dux never deletes",
                agent.name()
            ),
            Method::Delete,
            format!(
                "/api/v1/sessions/{}?delete_worktree=false",
                segment(&agent.id)
            ),
            None,
        )
        .forced(if_attached));
    }
    let mut question = format!("Delete agent {}", agent.name());
    let mut path = format!(
        "/api/v1/sessions/{}?delete_worktree={delete_worktree}",
        segment(&agent.id)
    );
    if delete_worktree {
        let _ = write!(question, " and its worktree {}", agent.directory());
    }
    if let Some(delete) = delete_folder {
        let _ = write!(path, "&delete_folder={delete}");
    }
    let shared_with = folder_shared_with(client, &agent, delete_folder);
    question.push_str(&folder_clause(
        &agent.workspace,
        delete_folder,
        &shared_with,
    ));
    let flagged = delete_branch.is_some() || delete_other_branches.is_some();
    let managed = agent.workspace.is_managed();
    if !flagged || !managed || !delete_worktree {
        // Single answer, no branch read: with no flag the server decides, a standalone agent has no
        // branch of its own, and a worktree that stays keeps every branch (the dialogs offer no box).
        let answer = match (delete_branch, delete_other_branches) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), _) | (_, Some(false)) => Some(false),
            (None, None) => None,
        };
        match answer {
            Some(true) => question.push_str(", deleting its branch"),
            Some(false) => question.push_str(", keeping its branch"),
            None => {}
        }
        if let Some(delete) = answer {
            let _ = write!(path, "&delete_branch={delete}");
        }
        let mut planned = Planned::new(question, Method::Delete, path, None).forced(if_attached);
        if managed && delete_worktree {
            // Read the file count alone: the branch offer also records the branches the agent was
            // on, which would change what the delete that follows says about them.
            let files = read_uncommitted_files(client, &agent);
            planned.notice = uncommitted_note(&agent.name(), &files);
        }
        return Ok(planned);
    }
    let offer: BranchOfferReply = client.get_json(&format!(
        "/api/v1/sessions/{}/branch-unpushed",
        segment(&agent.id)
    ))?;
    let plan = plan_branch_answers(&offer, delete_branch, delete_other_branches, &agent.name())?;
    question.push_str(&plan.question);
    let body = json!({ "branches": plan.answers });
    let mut planned = Planned::new(question, Method::Delete, path, Some(body)).forced(if_attached);
    let notes: Vec<String> = uncommitted_note(&agent.name(), &offer.uncommitted_files())
        .into_iter()
        .chain(plan.notice)
        .collect();
    planned.notice = (!notes.is_empty()).then(|| notes.join(" "));
    Ok(planned)
}

/// Who else uses the folder dux created for an agent being deleted, as the server answered.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FolderUsers {
    /// No other agent, or the question does not arise: the delete keeps the folder anyway.
    Nobody,
    /// This other agent works in the folder or a folder inside it, which keeps it.
    Agent(String),
    /// The server could not be asked or did not answer.
    Unknown,
}

/// Who else uses `agent`'s folder when the delete would otherwise take it: an agent working in
/// the folder dux created or a folder inside it, as the server reads it.
fn folder_shared_with(client: &Client, agent: &Agent, delete_folder: Option<bool>) -> FolderUsers {
    let Workspace::Folder {
        created_by_dux: true,
        ..
    } = agent.workspace
    else {
        return FolderUsers::Nobody;
    };
    if delete_folder == Some(false) {
        return FolderUsers::Nobody;
    }
    match client.get_json::<FolderFilesReply>(&format!(
        "/api/v1/sessions/{}/folder-files",
        segment(&agent.id)
    )) {
        Ok(FolderFilesReply {
            shared_with: Some(other),
        }) => FolderUsers::Agent(other),
        Ok(FolderFilesReply { shared_with: None }) => FolderUsers::Nobody,
        Err(_) => FolderUsers::Unknown,
    }
}

/// The part of `GET /api/v1/sessions/{id}/folder-files` the delete question reads.
#[derive(Deserialize)]
struct FolderFilesReply {
    #[serde(default)]
    shared_with: Option<String>,
}

/// What the delete question says of a standalone agent's folder, as the server will decide it:
/// a folder dux created is kept while `users` names another agent; else the answer given
/// decides, else who made the folder.
fn folder_clause(
    workspace: &Workspace,
    delete_folder: Option<bool>,
    users: &FolderUsers,
) -> String {
    let Workspace::Folder {
        folder_label,
        created_by_dux,
        ..
    } = workspace
    else {
        return String::new();
    };
    match (delete_folder, created_by_dux, users) {
        (Some(true) | None, true, FolderUsers::Agent(agent)) => {
            format!(", keeping its folder {folder_label}, which agent {agent} still uses")
        }
        (Some(true) | None, true, FolderUsers::Unknown) => format!(
            ", deleting its folder {folder_label} with everything in it unless another agent \
             still uses it, which dux could not learn"
        ),
        (Some(true), _, _) | (None, true, FolderUsers::Nobody) => {
            format!(", deleting its folder {folder_label} with everything in it")
        }
        (Some(false), _, _) | (None, false, _) => format!(", keeping its folder {folder_label}"),
    }
}

/// Whether a stop or a start is the usual one or the forced one (`--force`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Force {
    /// A stop that asks the programs to shut down and waits for them; a start
    /// that picks the conversation back up.
    Polite,
    /// A stop that ends the programs at once; a start that ends a running
    /// provider and starts fresh, without the conversation.
    Forced,
}

/// `dux agents stop <a>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
pub fn agents_stop(
    client: &Client,
    query: &str,
    force: Force,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let agent = find_agent(client, query)?;
    let (question, body) = match force {
        Force::Polite => (format!("Stop everything agent {} runs", agent.name()), None),
        Force::Forced => (
            format!(
                "Stop everything agent {} runs immediately, without waiting for its programs to \
                 shut down",
                agent.name()
            ),
            Some(json!({ "force": true })),
        ),
    };
    Ok(Planned::new(
        question,
        Method::Post,
        format!("/api/v1/sessions/{}/kill", segment(&agent.id)),
        body,
    )
    .forced(if_attached))
}

/// `dux agents start <a>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
pub fn agents_start(
    client: &Client,
    query: &str,
    force: Force,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let agent = find_agent(client, query)?;
    let question = match force {
        Force::Polite => format!("Start agent {}", agent.name()),
        Force::Forced => format!(
            "End the provider agent {} runs and start it fresh, without resuming its \
             conversation",
            agent.name()
        ),
    };
    Ok(Planned::new(
        question,
        Method::Post,
        format!("/api/v1/sessions/{}/reconnect", segment(&agent.id)),
        Some(json!({ "force": force == Force::Forced })),
    )
    .forced(if_attached))
}

/// Whether a recreate also restarts the running tabs that cannot follow the
/// recreated folder (`--restart-tabs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartTabs {
    /// Leave every running tab as it is.
    Leave,
    /// Stop those tabs and start them again once the checkout is back.
    Restart,
}

/// The refusal of a recreate of agent `name`'s working copy at `worktree_path` when the dux
/// offers none for `workspace`, with the dux's reason.
fn refused_by_dux(workspace: &Workspace, name: &str, worktree_path: &str) -> Result<(), CliError> {
    match workspace {
        Workspace::Managed {
            recreate_refused: Some(refused),
            ..
        } => Err(CliError::new(
            Exit::Failed,
            format!(
                "dux did not recreate agent {name}'s working copy at {worktree_path}: {refused}"
            ),
        )),
        Workspace::Managed { .. } | Workspace::Folder { .. } | Workspace::External { .. } => Ok(()),
    }
}

/// `dux agents recreate <a>`: check the agent's branch out again where its
/// working copy was.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, the agent is standalone or works in a worktree the person made, or
/// its working copy is still there.
pub fn agents_recreate(
    client: &Client,
    query: &str,
    restart: RestartTabs,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let listed = find_agent(client, query)?;
    let (branch_name, worktree_path) = match &listed.workspace {
        Workspace::Managed {
            branch_name,
            worktree_path,
            ..
        } => (branch_name, worktree_path),
        Workspace::External { worktree_label, .. } => {
            return Err(CliError::new(
                Exit::Usage,
                format!(
                    "dux did not recreate a working copy for agent {}: it runs in \
                     {worktree_label}, a worktree you made, and dux recreates only a worktree \
                     it manages. Bring the worktree back with git, or delete this agent.",
                    listed.name()
                ),
            ));
        }
        Workspace::Folder { .. } => {
            let made_by = listed
                .workspace
                .folder_made_by()
                .unwrap_or(crate::engine::FolderMadeBy::User);
            return Err(CliError::new(
                Exit::Usage,
                crate::engine::standalone_agent_refusal_in_folder(
                    &listed.name(),
                    made_by,
                    "recreate a working copy for",
                    "dux recreates only a worktree it manages for a project's agent.",
                )
                .plain(),
            ));
        }
    };
    // Nothing may have shown the agent since its folder went, so the dux looks
    // now; the agent is read again for the restart offer that look settles.
    let look: WorkingCopyLook = client.get_json(&format!(
        "/api/v1/sessions/{}/working-copy",
        segment(&listed.id)
    ))?;
    let agent = find_agent(client, &listed.id)?;
    let name = agent.name();
    if !look.missing {
        return Err(CliError::new(
            Exit::Failed,
            format!(
                "dux looked, and agent {name}'s working copy at {worktree_path} is there, so \
                 there is nothing to recreate: dux recreates a working copy only once its folder \
                 is gone."
            ),
        ));
    }
    refused_by_dux(&agent.workspace, &name, worktree_path)?;
    let offer = if let Workspace::Managed {
        recreate: Some(recreate),
        ..
    } = &agent.workspace
    {
        recreate.restart_offer.clone()
    } else {
        Vec::new()
    };
    let mut question = format!(
        "Recreate agent {name}'s working copy at {worktree_path} by checking its branch \
         {branch_name} out there again"
    );
    let mut notice = None;
    if restart == RestartTabs::Restart {
        if offer.is_empty() {
            notice = Some(format!(
                "No running tab of agent {name} needs a restart, so --restart-tabs changes \
                 nothing."
            ));
        } else {
            let _ = write!(
                question,
                ", then stop and start again its {} tabs, which cannot follow the folder",
                and_list(&offer)
            );
        }
    }
    let mut planned = Planned::new(
        question,
        Method::Post,
        format!(
            "/api/v1/sessions/{}/recreate-working-copy",
            segment(&agent.id)
        ),
        Some(json!({ "restart_tabs": restart == RestartTabs::Restart })),
    )
    .forced(if_attached);
    planned.notice = notice;
    Ok(planned)
}

/// `items` joined as a sentence lists them: "a", "a and b", "a, b and c".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `dux agents startup rerun <a>`: run the project's startup command again in
/// the agent's worktree.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, the agent is standalone, or its project has no startup command.
pub fn agents_startup_rerun(
    client: &Client,
    query: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let agent = find_agent(client, query)?;
    let name = agent.name();
    // A worktree the person made runs it again too; the dux refuses while its
    // folder is not a worktree of the project's repository.
    let (project_id, worktree_path) = match &agent.workspace {
        Workspace::Managed {
            project_id,
            worktree_path,
            ..
        }
        | Workspace::External {
            project_id,
            worktree_path,
            ..
        } => (project_id, worktree_path),
        Workspace::Folder { .. } => {
            let made_by = agent
                .workspace
                .folder_made_by()
                .unwrap_or(crate::engine::FolderMadeBy::User);
            return Err(CliError::new(
                Exit::Usage,
                crate::engine::standalone_agent_refusal_in_folder(
                    &name,
                    made_by,
                    "run a startup command for",
                    "A startup command provisions a new worktree, and this agent runs in a \
                     folder that already exists. Add its folder as a project if you want dux \
                     to provision worktrees for it.",
                )
                .plain(),
            ));
        }
    };
    let projects = projects(client)?;
    let project = projects
        .iter()
        .find(|project| &project.id == project_id)
        .ok_or_else(|| {
            CliError::new(
                Exit::Failed,
                format!("The project of agent {name} is no longer in dux, so it has no startup command to run."),
            )
        })?;
    if project
        .startup_command
        .as_deref()
        .is_none_or(|command| command.trim().is_empty())
    {
        return Err(CliError::new(
            Exit::Failed,
            crate::prose::Prose::new()
                .text(format!(
                    "Project {} has no startup command, so there is nothing to run again. Set \
                     one with ",
                    project.name
                ))
                .quoted(format!(
                    "dux projects set {} --startup-command <command>",
                    project.id
                ))
                .text(".")
                .plain(),
        ));
    }
    let mut planned = Planned::new(
        format!(
            "Run project {}'s startup command again in agent {name}'s worktree {worktree_path}",
            project.name
        ),
        Method::Post,
        format!(
            "/api/v1/sessions/{}/rerun-startup-command",
            segment(&agent.id)
        ),
        None,
    )
    .forced(if_attached);
    planned.started = Some(
        crate::prose::Prose::new()
            .text(format!(
                "The startup command of project {} is running in agent {name}'s worktree. Read \
                 its log with ",
                project.name
            ))
            .quoted(format!("dux agents startup logs {}", agent.id))
            .text(" once it ends.")
            .plain(),
    );
    Ok(planned)
}

/// Which startup command log to print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogPick<'a> {
    /// The newest log.
    Newest,
    /// The log of this name, as the list shows it.
    Named(&'a str),
    /// Every log's name and time, newest first, instead of one log.
    List,
}

/// The startup command logs of an agent or a project, as the route lists them.
#[derive(Deserialize)]
struct StartupLogs {
    entries: Vec<StartupLogEntry>,
    selected: Option<StartupLog>,
}

#[derive(Deserialize)]
struct StartupLogEntry {
    name: String,
    modified_at: Option<String>,
}

#[derive(Deserialize)]
struct StartupLog {
    content: String,
}

/// `dux agents startup logs <a>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, the agent is standalone, or the log asked for is not there.
pub fn agents_startup_logs(
    client: &Client,
    query: &str,
    pick: LogPick<'_>,
) -> Result<String, CliError> {
    let agent = find_agent(client, query)?;
    if let Some(made_by) = agent.workspace.folder_made_by() {
        return Err(CliError::new(
            Exit::Usage,
            crate::engine::standalone_agent_refusal_in_folder(
                &agent.name(),
                made_by,
                "read startup command logs of",
                "A startup command runs only in a worktree dux makes for a project's agent, \
                 so this agent has no startup command and no logs.",
            )
            .plain(),
        ));
    }
    startup_logs(
        client,
        &format!("/api/v1/sessions/{}/startup-logs", segment(&agent.id)),
        &format!("Agent {}", agent.name()),
        &format!("dux agents startup logs {}", agent.id),
        pick,
    )
}

/// `dux projects startup logs <p>`: the logs of every agent of the project.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// project, or the log asked for is not there.
pub fn projects_startup_logs(
    client: &Client,
    query: &str,
    pick: LogPick<'_>,
) -> Result<String, CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    startup_logs(
        client,
        &format!("/api/v1/projects/{}/startup-logs", segment(&project.id)),
        &format!("Project {}", project.name),
        &format!("dux projects startup logs {}", project.id),
        pick,
    )
}

/// The startup command logs at `route`, `owner` naming whose they are and
/// `command` the command that lists them.
fn startup_logs(
    client: &Client,
    route: &str,
    owner: &str,
    command: &str,
    pick: LogPick<'_>,
) -> Result<String, CliError> {
    let logs: StartupLogs = client.get_json(route)?;
    let content = match pick {
        LogPick::List => {
            let rows = logs
                .entries
                .into_iter()
                .map(|entry| {
                    let modified = entry.modified_at.unwrap_or_default();
                    Row {
                        id: entry.name.clone(),
                        cells: vec![entry.name.clone(), modified.clone()],
                        json: json!({ "name": entry.name, "modified_at": modified }),
                    }
                })
                .collect();
            return Ok(output::render(
                &Listing {
                    headers: vec!["NAME", "MODIFIED"],
                    rows,
                },
                Shape::Table,
            ));
        }
        LogPick::Newest => {
            logs.selected
                .ok_or_else(|| {
                    CliError::new(
                        Exit::Failed,
                        format!(
                            "{owner} has no startup command log yet: its startup command has not \
                             run."
                        ),
                    )
                })?
                .content
        }
        LogPick::Named(name) => {
            if !logs.entries.iter().any(|entry| entry.name == name) {
                return Err(CliError::new(
                    Exit::Failed,
                    crate::prose::Prose::new()
                        .text(format!(
                            "{owner} has no startup command log named {name}. List its logs with "
                        ))
                        .quoted(format!("{command} --list"))
                        .text(".")
                        .plain(),
                ));
            }
            client
                .get_json::<StartupLog>(&format!("{route}/content?name={}", segment(name)))?
                .content
        }
    };
    if content.is_empty() || content.ends_with('\n') {
        Ok(content)
    } else {
        Ok(format!("{content}\n"))
    }
}

/// `dux agents rename <a> <name>`, renaming the git branch too when
/// `rename_branch` is set.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, `name` is empty, or the branch is to be renamed and the agent has none
/// or works in a worktree the person made.
pub fn agents_rename(
    client: &Client,
    query: &str,
    name: &str,
    rename_branch: crate::engine::BranchRename,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CliError::new(
            Exit::Usage,
            "An agent name cannot be empty. Type the name to rename the agent to.",
        ));
    }
    let agent = find_agent(client, query)?;
    if let Workspace::External {
        branch_name,
        worktree_label,
        ..
    } = &agent.workspace
        && rename_branch == crate::engine::BranchRename::AlsoTheBranch
    {
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "dux did not rename agent {}: its branch {branch_name} belongs to \
                 {worktree_label}, a worktree you made, and dux never renames it. Leave out \
                 --rename-branch to rename only the agent.",
                agent.name()
            ),
        ));
    }
    let branch = agent.branch_name().map(str::to_string);
    if branch.is_none() && rename_branch == crate::engine::BranchRename::AlsoTheBranch {
        let made_by = agent
            .workspace
            .folder_made_by()
            .unwrap_or(crate::engine::FolderMadeBy::User);
        return Err(CliError::new(
            Exit::Usage,
            crate::engine::standalone_agent_refusal_in_folder(
                &agent.name(),
                made_by,
                "rename in git",
                "Leave out --rename-branch to rename only the agent.",
            )
            .plain(),
        ));
    }
    let also_branch =
        rename_branch == crate::engine::BranchRename::AlsoTheBranch && branch.is_some();
    let question = match &branch {
        Some(branch) if also_branch => format!(
            "Rename agent {} to {name} and its git branch {branch} to {name}",
            agent.name()
        ),
        _ => format!("Rename agent {} to {name}", agent.name()),
    };
    let mut planned = Planned::new(
        question,
        Method::Patch,
        format!("/api/v1/sessions/{}", segment(&agent.id)),
        Some(json!({ "title": name, "rename_branch": also_branch })),
    )
    .forced(if_attached);
    if let Some(branch) = branch.filter(|_| also_branch) {
        let pushed = branch_pushed(client, &agent.id);
        if pushed || agent.rename_warning_pr.is_some() {
            let pushed = if pushed {
                crate::engine::BranchPushed::Pushed
            } else {
                crate::engine::BranchPushed::NotPushed
            };
            planned.notice = Some(
                crate::engine::rename_branch_note_prose(&branch, agent.rename_warning_pr, pushed)
                    .plain(),
            );
        }
    }
    Ok(planned)
}

/// `dux agents set <a>`: the settings an agent carries, answered by the dux
/// before it replies.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, or `provider` names no configured provider.
pub fn agents_set(
    client: &Client,
    query: &str,
    provider: Option<&str>,
    auto_reopen: Option<bool>,
    if_attached: IfAttached,
) -> Result<AnsweredChange, CliError> {
    let agent = find_agent(client, query)?;
    if let Some(provider) = provider {
        check_provider(client, provider)?;
    }
    let name = agent.name();
    let mut body = serde_json::Map::new();
    let mut asks = Vec::new();
    let mut says = Vec::new();
    if let Some(provider) = provider {
        body.insert("provider".into(), json!(provider));
        asks.push(format!("change agent {name}'s provider to {provider}"));
        says.push(format!(
            "Agent {name} now uses {provider} when it next starts."
        ));
    }
    if let Some(open) = auto_reopen {
        body.insert("auto_reopen".into(), json!(open));
        if open {
            asks.push(format!("allow agent {name} to reopen when dux starts"));
            let project = if agent.project_id().is_some() {
                ", its project allows it,"
            } else {
                ""
            };
            says.push(format!(
                "Startup auto-reopen is now enabled for agent {name}. It comes back only if \
                 the global auto-reopen setting is on{project} and it was running when dux \
                 stopped."
            ));
        } else {
            asks.push(format!("stop agent {name} reopening when dux starts"));
            says.push(format!(
                "Startup auto-reopen is now disabled for agent {name}, so it will not come back \
                 when dux starts."
            ));
        }
    }
    if provider.is_some() {
        says.push("A running agent keeps its current provider until then.".to_string());
    }
    Ok(AnsweredChange::new(
        sentence_start(&asks.join(" and ")),
        Method::Patch,
        with_force(
            format!("/api/v1/sessions/{}", segment(&agent.id)),
            if_attached,
        ),
        Some(Value::Object(body)),
        says.join(" "),
    ))
}

/// `dux agents tabs add <a>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
pub fn tabs_add(
    client: &Client,
    query: &str,
    provider: Option<&str>,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let agent = find_agent(client, query)?;
    let what = provider.map_or("a tab".to_string(), |p| format!("a {p} tab"));
    Ok(Planned::new(
        format!("Add {what} to agent {}", agent.name()),
        Method::Post,
        format!("/api/v1/sessions/{}/tabs", segment(&agent.id)),
        Some(json!({ "provider": provider })),
    )
    .forced(if_attached))
}

/// What a tab verb acts on: the question's words and the tab's address.
fn tab_address(
    client: &Client,
    agent: &str,
    tab: &str,
) -> Result<(String, String, String), CliError> {
    let agent = find_agent(client, agent)?;
    let (tab, label) = find_tab(&agent, tab)?;
    Ok((
        agent.name(),
        label,
        format!(
            "/api/v1/sessions/{}/tabs/{}",
            segment(&agent.id),
            segment(&tab.id)
        ),
    ))
}

/// `dux agents tabs rm <a> <tab>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or the agent or tab is not named by exactly
/// one.
pub fn tabs_rm(
    client: &Client,
    agent: &str,
    tab: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let agent = find_agent(client, agent)?;
    let strip = agent.strip();
    let found = output::select("tab", tab, &strip, StripTab::id, StripTab::label)?;
    let path = format!(
        "/api/v1/sessions/{}/tabs/{}",
        segment(&agent.id),
        segment(found.id())
    );
    let (question, path) = match found {
        StripTab::Open(..) => (
            format!("Close the {} tab of agent {}", found.label(), agent.name()),
            path,
        ),
        // Closing it again is the retry: a close without force_stop only says it
        // is already closing.
        StripTab::Closing(..) => (
            format!(
                "Force-stop the program of the {} tab of agent {}, which is already closing: \
                 its program has not exited yet",
                found.label(),
                agent.name()
            ),
            format!("{path}?force_stop=true"),
        ),
    };
    Ok(Planned::new(question, Method::Delete, path, None).forced(if_attached))
}

/// `dux agents tabs start <a> <tab>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or the agent or tab is not named by exactly
/// one.
pub fn tabs_start(
    client: &Client,
    agent: &str,
    tab: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let (agent, label, path) = tab_address(client, agent, tab)?;
    Ok(Planned::new(
        format!("Start the {label} tab of agent {agent}"),
        Method::Post,
        format!("{path}/start"),
        None,
    )
    .forced(if_attached))
}

/// `dux agents tabs stop <a> <tab>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or the agent or tab is not named by exactly
/// one.
pub fn tabs_stop(
    client: &Client,
    agent: &str,
    tab: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let (agent, label, path) = tab_address(client, agent, tab)?;
    Ok(Planned::new(
        format!("Stop the {label} tab of agent {agent}"),
        Method::Post,
        format!("{path}/stop"),
        None,
    )
    .forced(if_attached))
}

/// `dux agents tabs make-first <a> <tab>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or the agent or tab is not named by exactly
/// one.
pub fn tabs_make_first(
    client: &Client,
    agent: &str,
    tab: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let (agent, label, path) = tab_address(client, agent, tab)?;
    Ok(Planned::new(
        format!("Make the {label} tab the first tab of agent {agent}"),
        Method::Post,
        format!("{path}/make-first"),
        None,
    )
    .forced(if_attached))
}

/// `dux agents tabs set <a> <tab> --provider <name>`: the tab's provider, which
/// takes effect on its next launch.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, the agent or tab is not
/// named by exactly one, or `provider` names no configured provider.
pub fn tabs_set(
    client: &Client,
    agent: &str,
    tab: &str,
    provider: &str,
    if_attached: IfAttached,
) -> Result<AnsweredChange, CliError> {
    check_provider(client, provider)?;
    let (name, label, path) = tab_address(client, agent, tab)?;
    Ok(AnsweredChange::new(
        format!("Change the {label} tab of agent {name} to {provider}"),
        Method::Patch,
        with_force(path, if_attached),
        Some(json!({ "provider": provider })),
        format!(
            "The {label} tab of agent {name} now uses {provider} when it next starts. A running \
             tab keeps its current provider until then."
        ),
    ))
}

/// `dux agents prs attach <a> <ref>`. The reference goes as typed: the dux
/// resolves a bare number against a project agent's own repository, and refuses
/// a bare number for a standalone agent before anything is asked.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single agent,
/// or a bare number is given for a standalone agent.
pub fn prs_attach(client: &Client, query: &str, reference: &str) -> Result<Planned, CliError> {
    let agent = find_agent(client, query)?;
    if agent.workspace.folder_made_by().is_some()
        && let Ok(parsed) = crate::pr_reference::parse_typed_reference(reference)
        && parsed.owner_repo.is_none()
        && let Some(number) = parsed.number
    {
        return Err(CliError::new(
            Exit::Usage,
            crate::engine::pull_requests::standalone_bare_pr_number_refusal(&agent.name(), number)
                .plain(),
        ));
    }
    Ok(Planned::new(
        format!("Attach pull request {reference} to agent {}", agent.name()),
        Method::Post,
        format!("/api/v1/sessions/{}/pull-requests", segment(&agent.id)),
        Some(json!({ "pr": reference })),
    ))
}

/// The agent `query` names, refused before anything is asked when it is a standalone one (no
/// branches), in the sentence the dux itself refuses with.
fn branch_pr_agent(client: &Client, query: &str) -> Result<Agent, CliError> {
    let agent = find_agent(client, query)?;
    if let Some(made_by) = agent.workspace.folder_made_by() {
        return Err(CliError::new(
            Exit::Usage,
            crate::engine::standalone_agent_refusal_in_folder(
                &agent.name(),
                made_by,
                crate::engine::pull_requests::PR_BRANCHES_FEATURE,
                crate::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
            )
            .plain(),
        ));
    }
    Ok(agent)
}

/// The agent a pull-request verb acts on and the pull request it names.
fn pr_address(client: &Client, query: &str, reference: &str) -> Result<(Agent, Pr), CliError> {
    let agent = find_agent(client, query)?;
    let pr = find_pr(&agent, reference)?.clone();
    Ok((agent, pr))
}

/// A change to one of `agent`'s pull requests, at `route` under its
/// pull-request address.
fn pr_change(agent: &Agent, pr: &Pr, question: String, route: &str) -> Planned {
    Planned::new(
        question,
        Method::Post,
        format!(
            "/api/v1/sessions/{}/pull-requests/{route}",
            segment(&agent.id)
        ),
        Some(pr.key()),
    )
}

/// `dux agents prs detach <a> <ref>`. One dux only found is refused before anything is asked,
/// naming the verb that does what the user wants.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, the agent or the pull
/// request is not named by exactly one, or the pull request was not attached.
pub fn prs_detach(client: &Client, query: &str, reference: &str) -> Result<Planned, CliError> {
    let (agent, pr) = pr_address(client, query, reference)?;
    let name = agent.name();
    if !pr.attached {
        let label = pr.label();
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "{label} on {name} was found by dux, not attached; hide it instead (dux agents \
                 prs hide {} {})",
                agent.id, pr.url
            ),
        ));
    }
    let question = format!(
        "Detach pull request #{} ({}) from agent {name}",
        pr.number, pr.owner_repo
    );
    Ok(pr_change(&agent, &pr, question, "detach"))
}

/// `dux agents prs hide <a> <ref>`. One only attached is refused before
/// anything is asked: hiding is for what dux found.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, the agent or the pull
/// request is not named by exactly one, or the pull request was only attached.
pub fn prs_hide(client: &Client, query: &str, reference: &str) -> Result<Planned, CliError> {
    let (agent, pr) = pr_address(client, query, reference)?;
    let name = agent.name();
    let label = pr.label();
    if !pr.found {
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "{label} on {name} was attached, not found by dux; detach it instead (dux agents \
                 prs detach {} {})",
                agent.id, pr.url
            ),
        ));
    }
    let question = format!("Hide pull request {label} on agent {name}");
    Ok(pr_change(&agent, &pr, question, "hide"))
}

/// `dux agents prs unhide <a> <ref>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or the agent or the pull
/// request is not named by exactly one.
pub fn prs_unhide(client: &Client, query: &str, reference: &str) -> Result<Planned, CliError> {
    let (agent, pr) = pr_address(client, query, reference)?;
    let question = format!(
        "Show pull request {} again on agent {}",
        pr.label(),
        agent.name()
    );
    Ok(pr_change(&agent, &pr, question, "show"))
}

/// `dux agents prs sort <a> <mode>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single agent.
pub fn prs_sort(
    client: &Client,
    query: &str,
    mode: crate::wire::PullRequestSort,
) -> Result<Planned, CliError> {
    let agent = find_agent(client, query)?;
    let order = match mode {
        crate::wire::PullRequestSort::Automatic => "automatic order",
        crate::wire::PullRequestSort::Manual => "your own order",
    };
    Ok(Planned::new(
        format!("Put agent {}'s pull requests in {order}", agent.name()),
        Method::Put,
        format!("/api/v1/sessions/{}/pull-requests/sort", segment(&agent.id)),
        Some(json!({ "mode": mode })),
    ))
}

/// `dux agents prs move <a> <ref> <to>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, the agent or the pull
/// request is not named by exactly one, the agent is a standalone one, or the
/// user hid the pull request or `to` is a position past the ones it shows. One
/// the setting hides because it is finished is left to the dux to answer.
pub fn prs_move(
    client: &Client,
    query: &str,
    reference: &str,
    to: crate::wire::PullRequestMove,
) -> Result<Planned, CliError> {
    use crate::wire::{PullRequestMove, PullRequestMoveNamed};
    let (agent, pr) = pr_address(client, query, reference)?;
    let name = agent.name();
    if !pr.hidden_as_finished() && !agent.prs.iter().any(|shown| shown.url == pr.url) {
        return Err(CliError::new(
            Exit::Usage,
            crate::engine::pull_requests::hidden_move_refusal(&pr.label(), &name).plain(),
        ));
    }
    if let PullRequestMove::Position(n) = to
        && (n == 0 || n > agent.prs.len())
    {
        return Err(CliError::new(
            Exit::Usage,
            crate::engine::pull_requests::position_out_of_range_refusal(&name, agent.prs.len())
                .plain(),
        ));
    }
    let place = match to {
        PullRequestMove::Named(PullRequestMoveNamed::Top) => "to the top".to_string(),
        PullRequestMove::Named(PullRequestMoveNamed::Up) => "up".to_string(),
        PullRequestMove::Named(PullRequestMoveNamed::Down) => "down".to_string(),
        PullRequestMove::Position(n) => format!("to position {n}"),
    };
    Ok(Planned::new(
        format!("Move pull request {} {place} on agent {name}", pr.label()),
        Method::Post,
        format!("/api/v1/sessions/{}/pull-requests/move", segment(&agent.id)),
        Some(json!({ "pr": pr.key(), "to": to })),
    ))
}

/// Who a new terminal belongs to.
#[derive(Debug)]
pub enum TerminalFor {
    /// An agent's companion terminal, by the agent's id or name.
    Agent(String),
    /// A project terminal, by the project's id or name.
    Project(String),
    /// A terminal that belongs to nothing.
    Standalone,
    /// A new tab of a terminal row, by the row's id or the id or name of a
    /// terminal of it.
    Row(String),
}

/// `dux terminals add`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or the owner named names no single agent or
/// project.
pub fn terminals_add(
    client: &Client,
    owner: TerminalFor,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let (question, path) = match owner {
        TerminalFor::Agent(query) => {
            let agent = find_agent(client, &query)?;
            (
                format!("Open a terminal in agent {}'s worktree", agent.name()),
                format!("/api/v1/sessions/{}/terminals", segment(&agent.id)),
            )
        }
        TerminalFor::Project(query) => {
            let projects = projects(client)?;
            let project = find_project(&projects, &query)?;
            (
                format!("Open a terminal in project {}", project.name),
                format!("/api/v1/projects/{}/terminals", segment(&project.id)),
            )
        }
        TerminalFor::Standalone => (
            "Open a standalone terminal in the home folder".to_string(),
            "/api/v1/terminals".to_string(),
        ),
        TerminalFor::Row(query) => {
            let document = WorkspaceDocument::read(client)?;
            let row = find_terminal_row(&document.terminals, &query)?;
            let owner = row.tabs.first().map_or_else(String::new, |first| {
                format!(" ({})", owner_words(&first.owner, &document))
            });
            (
                format!(
                    "Open a terminal as a new tab of {}{owner}",
                    row.name()
                ),
                format!("/api/v1/terminal-rows/{}/terminals", segment(&row.id)),
            )
        }
    };
    Ok(Planned::new(question, Method::Post, path, None).forced(if_attached))
}

/// How much `dux terminals rm` closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalsRm {
    /// The one terminal named.
    Terminal,
    /// The whole terminal row the terminal or row id named is part of, every
    /// tab of it (`--row`).
    Row,
}

/// `dux terminals rm <t>`, or `dux terminals rm --row <t>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single terminal, or
/// for `--row` no terminal row.
pub fn terminals_rm(
    client: &Client,
    query: &str,
    what: TerminalsRm,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let document = WorkspaceDocument::read(client)?;
    let closing = closing_terminals(client)?;
    let listed: Vec<ListedTerminal<'_>> = document
        .terminals
        .iter()
        .map(ListedTerminal::Open)
        .chain(closing.iter().map(ListedTerminal::Closing))
        .collect();
    if what == TerminalsRm::Row {
        return terminal_row_rm(&document, &listed, query, if_attached);
    }
    let terminal = output::select(
        "terminal",
        query,
        &listed,
        ListedTerminal::id,
        ListedTerminal::label,
    )?;
    let id = segment(terminal.id());
    let path = match terminal.owner() {
        Owner::Session { session_id } => {
            format!("/api/v1/sessions/{}/terminals/{id}", segment(session_id))
        }
        Owner::Project { project_id } => {
            format!("/api/v1/projects/{}/terminals/{id}", segment(project_id))
        }
        Owner::Standalone { .. } => format!("/api/v1/terminals/{id}"),
    };
    let owner = owner_words(terminal.owner(), &document);
    let (question, path) = match terminal {
        ListedTerminal::Open(open) => (format!("Close {} ({owner})", open.label), path),
        // Closing it again is the retry: a close without force_stop only says it
        // is already closing.
        ListedTerminal::Closing(closing) => (
            format!(
                "Force-stop {} ({owner}), which is already closing: its shell has not exited yet",
                closing.label
            ),
            format!("{path}?force_stop=true"),
        ),
    };
    Ok(Planned::new(question, Method::Delete, path, None).forced(if_attached))
}

/// `dux terminals rm --row <t>`: the row closes its open tabs and force-stops
/// the ones already closing, which the question names apart.
fn terminal_row_rm(
    document: &WorkspaceDocument,
    listed: &[ListedTerminal<'_>],
    query: &str,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let id = if let Some(row) = listed
        .iter()
        .filter_map(ListedTerminal::row_id)
        .find(|row| *row == query)
    {
        row.to_string()
    } else {
        let terminal = output::select(
            "terminal",
            query,
            listed,
            ListedTerminal::id,
            ListedTerminal::label,
        )?;
        terminal
            .row_id()
            .ok_or_else(|| in_no_terminal_row(terminal.label()))?
            .to_string()
    };
    let mut open: Vec<&Terminal> = Vec::new();
    let mut closing: Vec<&ClosingTerminal> = Vec::new();
    for terminal in listed.iter().filter(|t| t.row_id() == Some(id.as_str())) {
        match terminal {
            ListedTerminal::Open(terminal) => open.push(terminal),
            ListedTerminal::Closing(terminal) => closing.push(terminal),
        }
    }
    open.sort_by_key(|terminal| terminal.row.as_ref().map_or(0, |row| row.tab_index));
    let first = open.first().map(|t| (&t.label, &t.owner)).or_else(|| {
        closing.first().map(|t| {
            let kept = t
                .row
                .as_ref()
                .and_then(|row| row.list_row.as_ref())
                .map_or(&t.label, |list_row| &list_row.name);
            (kept, &t.owner)
        })
    });
    let (name, owner) = first.map_or_else(
        || (id.clone(), String::new()),
        |(label, owner)| {
            (
                label.clone(),
                format!(" ({})", owner_words(owner, document)),
            )
        },
    );
    let labels = |tabs: &[&str]| tabs.join(", ");
    let open_labels: Vec<&str> = open.iter().map(|t| t.label.as_str()).collect();
    let closing_labels: Vec<&str> = closing.iter().map(|t| t.label.as_str()).collect();
    let question = match (open_labels.is_empty(), closing_labels.is_empty()) {
        (_, true) => format!("Close every tab of {name}{owner}: {}", labels(&open_labels)),
        (true, false) => format!(
            "Force-stop every tab of {name}{owner}, already closing: {}",
            labels(&closing_labels)
        ),
        (false, false) => format!(
            "Close every tab of {name}{owner}: {}, and force-stop {}, already closing",
            labels(&open_labels),
            labels(&closing_labels)
        ),
    };
    let mut path = format!("/api/v1/terminal-rows/{}", segment(&id));
    if !closing.is_empty() {
        path.push_str("?force_stop=true");
    }
    Ok(Planned::new(question, Method::Delete, path, None).forced(if_attached))
}

// ---------------------------------------------------------------------------
// Ordering the sidebar and an agent's tabs
// ---------------------------------------------------------------------------

/// Where a row goes: an edge, a step, or a position counted from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveTo {
    /// The top of the list.
    Top,
    /// The bottom of the list.
    Bottom,
    /// One place toward the top.
    Up,
    /// One place toward the bottom.
    Down,
    /// A position counted from 1.
    Position(std::num::NonZeroUsize),
}

/// One row of the sidebar as the command line names it: an agent, or a
/// project or standalone terminal row by the terminal that names it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SidebarRow {
    Agent(String),
    Terminal {
        row_id: String,
        terminal_id: String,
        name: String,
    },
}

impl SidebarRow {
    fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Agent(id) => Some(id),
            Self::Terminal { .. } => None,
        }
    }
}

/// A project or standalone terminal row, folded from its tabs.
struct ListTerminal {
    row_id: String,
    /// The tab the row is named after and moves by: the row's first tab.
    terminal_id: String,
    /// The first tab's place among the row's tabs.
    tab_index: usize,
    name: String,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
    busy: bool,
    after_agent: Option<String>,
}

/// What a move is computed against: the agents, the terminal rows and the
/// sort mode as the running dux holds them.
struct SidebarState {
    sessions: Vec<Agent>,
    terminals: Vec<Terminal>,
    sort: String,
}

/// The complete row order the sidebar shows, plus the terminal rows it was
/// built from.
struct SidebarPlan {
    rows: Vec<SidebarRow>,
    list_terminals: Vec<ListTerminal>,
}

#[derive(Deserialize)]
struct AgentSortRead {
    #[serde(default = "default_agent_sort")]
    agent_sort: String,
}

fn default_agent_sort() -> String {
    "active".to_string()
}

fn time_or_epoch(text: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(text)
        .map_or(chrono::DateTime::<chrono::Utc>::MIN_UTC, |time| {
            time.with_timezone(&chrono::Utc)
        })
}

fn sidebar_state(client: &Client) -> Result<SidebarState, CliError> {
    let sort: AgentSortRead = client.get_json("/api/v1/bootstrap")?;
    Ok(SidebarState {
        sessions: agents(client)?
            .into_iter()
            .filter(|agent| !agent.removing)
            .collect(),
        terminals: client.get_json("/api/v1/terminals")?,
        sort: sort.agent_sort,
    })
}

/// The core model's view of one agent, built from the wire's facts for the
/// ordering decision alone.
fn session_model(agent: &Agent) -> AgentSession {
    let workspace = match &agent.workspace {
        Workspace::Managed {
            project_id,
            branch_name,
            worktree_path,
            ..
        } => AgentWorkspace::Managed(ManagedWorkspace {
            project_id: project_id.clone(),
            project_path: None,
            source_branch: String::new(),
            branch_name: branch_name.clone(),
            initial_branch: branch_name.clone(),
            branch_provenance: BranchProvenance::Unknown,
            worktree_path: worktree_path.clone(),
        }),
        Workspace::External {
            project_id,
            branch_name,
            worktree_path,
            ..
        } => AgentWorkspace::External(ExternalWorkspace {
            project_id: project_id.clone(),
            project_path: None,
            source_branch: String::new(),
            branch_name: branch_name.clone(),
            initial_branch: branch_name.clone(),
            worktree_path: worktree_path.clone(),
        }),
        Workspace::Folder { folder_path, .. } => {
            AgentWorkspace::Folder(FolderWorkspace::chosen(folder_path.clone()))
        }
    };
    AgentSession {
        id: agent.id.clone(),
        slot_tab_id: agent.slot_tab_id.clone(),
        provider: ProviderKind::new(&agent.provider),
        workspace,
        title: agent.title.clone(),
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: SessionStatus::from_str(&agent.status),
        created_at: time_or_epoch(&agent.created_at),
        updated_at: time_or_epoch(&agent.updated_at),
        last_focused_tab: None,
    }
}

/// The project and standalone terminal rows, folded from their tabs the way
/// both surfaces fold them: named and created by the first tab, updated by the
/// latest one, and busy while any tab works or takes typing.
fn list_terminals(terminals: &[Terminal]) -> Vec<ListTerminal> {
    let mut folded: Vec<ListTerminal> = Vec::new();
    for terminal in terminals {
        // Only a project or standalone terminal is a tab of a row.
        let Some(row) = &terminal.row else {
            continue;
        };
        let row_id = row.id.clone();
        let tab_index = row.tab_index;
        let created = time_or_epoch(&terminal.created_at);
        let updated = time_or_epoch(&terminal.updated_at);
        if let Some(existing) = folded.iter_mut().find(|row| row.row_id == row_id) {
            existing.created_at = existing.created_at.min(created);
            existing.updated_at = existing.updated_at.max(updated);
            existing.busy |= terminal.working || terminal.typing;
            if tab_index < existing.tab_index {
                existing.tab_index = tab_index;
                existing.terminal_id.clone_from(&terminal.id);
                existing.name.clone_from(&terminal.label);
            }
            continue;
        }
        folded.push(ListTerminal {
            row_id,
            terminal_id: terminal.id.clone(),
            tab_index,
            name: terminal.label.clone(),
            created_at: created,
            updated_at: updated,
            busy: terminal.working || terminal.typing,
            after_agent: terminal.list_after.clone(),
        });
    }
    folded
}

fn sidebar_plan(state: &SidebarState) -> SidebarPlan {
    let models: Vec<AgentSession> = state.sessions.iter().map(session_model).collect();
    let list_terminals = list_terminals(&state.terminals);
    let facts: Vec<TerminalRowFacts<'_>> = list_terminals
        .iter()
        .map(|terminal| TerminalRowFacts {
            name: &terminal.name,
            created_at: terminal.created_at,
            updated_at: terminal.updated_at,
            busy: terminal.busy,
            after_agent: terminal.after_agent.as_deref(),
        })
        .collect();
    let mode = crate::config_effective::effective_agent_sort(&state.sort);
    let hot: Vec<bool> = state
        .sessions
        .iter()
        .map(|agent| agent.activity.is_hot())
        .collect();
    let own_terminal: Vec<bool> = state
        .sessions
        .iter()
        .map(|agent| !agent.terminals.is_empty())
        .collect();
    let rows = crate::flat_list::order_rows(
        &models,
        &facts,
        mode,
        &AgentRowFacts {
            is_hot: &|index| hot[index],
            is_visible: &|_| true,
            has_running_terminal: &|index| own_terminal[index],
        },
        &|_| true,
    );
    let flat: Vec<FlatRow> = rows
        .main
        .into_iter()
        .chain(rows.inactive.into_iter().map(FlatRow::Agent))
        .collect();
    SidebarPlan {
        rows: flat
            .into_iter()
            .map(|row| match row {
                FlatRow::Agent(index) => SidebarRow::Agent(models[index].id.clone()),
                FlatRow::Terminal(index) => SidebarRow::Terminal {
                    row_id: list_terminals[index].row_id.clone(),
                    terminal_id: list_terminals[index].terminal_id.clone(),
                    name: list_terminals[index].name.clone(),
                },
            })
            .collect(),
        list_terminals,
    }
}

/// The agent `query` names among the sidebar's rows: its row's index and its
/// name.
fn select_sidebar_row_agent(
    state: &SidebarState,
    plan: &SidebarPlan,
    query: &str,
) -> Result<(usize, String), CliError> {
    let shown: Vec<(usize, String, String)> = plan
        .rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let id = row.agent_id()?;
            let agent = state.sessions.iter().find(|agent| agent.id == id)?;
            Some((index, agent.id.clone(), agent.name()))
        })
        .collect();
    let found = output::select("agent", query, &shown, |row| &row.1, |row| &row.2)?;
    Ok((found.0, found.2.clone()))
}

/// The new order after moving the item at `from`, or `None` when it is already
/// where it was asked to go.
fn moved<T: Clone>(
    items: &[T],
    from: usize,
    to: MoveTo,
    past_end: impl FnOnce(usize, usize) -> CliError,
) -> Result<Option<(Vec<T>, usize)>, CliError> {
    let len = items.len();
    let target = match to {
        MoveTo::Top => 0,
        MoveTo::Bottom => len - 1,
        MoveTo::Up if from == 0 => return Ok(None),
        MoveTo::Up => from - 1,
        MoveTo::Down if from + 1 >= len => return Ok(None),
        MoveTo::Down => from + 1,
        MoveTo::Position(position) if position.get() > len => {
            return Err(past_end(position.get(), len));
        }
        MoveTo::Position(position) => position.get() - 1,
    };
    if target == from {
        return Ok(None);
    }
    let mut moved = items.to_vec();
    let item = moved.remove(from);
    moved.insert(target, item);
    Ok(Some((moved, target)))
}

/// The words one kind of row uses when a move changes nothing.
struct NoMoveWords {
    subject: String,
    first: String,
    last: String,
    /// Where it is; empty for a tab, whose place needs no noun.
    at: String,
}

/// The sentence for a move that would leave the row where it is, called only
/// when the row already holds the place `to` asks for.
fn no_move_sentence(words: &NoMoveWords, len: usize, to: MoveTo) -> String {
    let place = if words.at.is_empty() {
        String::new()
    } else {
        format!(" {}", words.at)
    };
    match to {
        MoveTo::Top | MoveTo::Up => {
            format!(
                "{} is already {}, so nothing moved.\n",
                words.subject, words.first
            )
        }
        MoveTo::Bottom | MoveTo::Down => {
            format!(
                "{} is already {}, so nothing moved.\n",
                words.subject, words.last
            )
        }
        MoveTo::Position(position) => format!(
            "{} is already at position {position} of {len}{place}, so nothing moved.\n",
            words.subject
        ),
    }
}

/// What a sidebar move does.
enum SidebarMove {
    /// Nothing is sent: this is what the command prints.
    Nothing(String),
    /// The row lands at `index`, counted from 0, once `update` is applied.
    To { index: usize, update: SidebarUpdate },
}

/// Move the row at `from` to the furthest place in the direction `to` names
/// that the sidebar can show it at; a position it cannot show it at is
/// refused, naming the ones it can. `noun` names the row inside a sentence.
fn sidebar_move(
    state: &SidebarState,
    plan: &SidebarPlan,
    from: usize,
    to: MoveTo,
    words: &NoMoveWords,
    noun: &str,
) -> Result<SidebarMove, CliError> {
    let len = plan.rows.len();
    let shown_at = |target: usize| -> Option<(usize, SidebarUpdate)> {
        let mut rows = plan.rows.clone();
        let row = rows.remove(from);
        rows.insert(target, row.clone());
        let update = sidebar_update(state, plan, &rows);
        let lands = predicted_rows(state, plan, &update)
            .iter()
            .position(|shown| shown == &row);
        (lands == Some(target)).then_some((target, update))
    };
    let found = match to {
        MoveTo::Top => (0..from).find_map(shown_at),
        MoveTo::Up => (0..from).rev().find_map(shown_at),
        MoveTo::Bottom => (from + 1..len).rev().find_map(shown_at),
        MoveTo::Down => (from + 1..len).find_map(shown_at),
        MoveTo::Position(position) if position.get() > len => {
            return Err(past_end_sidebar_at(position.get(), len));
        }
        MoveTo::Position(position) if position.get() - 1 == from => None,
        MoveTo::Position(position) => {
            let found = shown_at(position.get() - 1);
            if found.is_none() {
                let reachable: Vec<usize> = (0..len)
                    .filter(|&target| target == from || shown_at(target).is_some())
                    .map(|target| target + 1)
                    .collect();
                return Err(CliError::new(
                    Exit::Usage,
                    format!(
                        "The sidebar cannot show {noun} at position {position} of {len}. It can show it at {}.",
                        positions_named(&reachable)
                    ),
                ));
            }
            found
        }
    };
    if let Some((index, update)) = found {
        return Ok(SidebarMove::To { index, update });
    }
    let at_the_edge = match to {
        MoveTo::Top | MoveTo::Up => from == 0,
        MoveTo::Bottom | MoveTo::Down => from + 1 == len,
        MoveTo::Position(_) => true,
    };
    if at_the_edge {
        return Ok(SidebarMove::Nothing(no_move_sentence(words, len, to)));
    }
    let edge = if matches!(to, MoveTo::Top | MoveTo::Up) {
        "highest"
    } else {
        "lowest"
    };
    Ok(SidebarMove::Nothing(format!(
        "{} stays at position {} of {len} in the sidebar, the {edge} place the sidebar can show it, so nothing moved.\n",
        words.subject,
        from + 1
    )))
}

/// `positions`, ascending and counted from 1, as runs: "positions 1 to 3 or
/// 5", or "position 2".
fn positions_named(positions: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &position in positions {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == position => *last = position,
            _ => runs.push((position, position)),
        }
    }
    let named: Vec<String> = runs
        .iter()
        .map(|&(first, last)| {
            if first == last {
                first.to_string()
            } else {
                format!("{first} to {last}")
            }
        })
        .collect();
    let noun = if positions.len() == 1 {
        "position"
    } else {
        "positions"
    };
    match named.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            format!("{noun} {} or {last}", rest.join(", "))
        }
        _ => format!("{noun} {}", named.concat()),
    }
}

/// A new order for the sidebar's lists, with the project and standalone
/// terminal rows whose place it moves.
struct SidebarUpdate {
    session_ids: Vec<String>,
    terminal_ids: Vec<String>,
    /// Every project and standalone row's new anchor, changed or not, for
    /// predicting what the sidebar will show.
    anchors: Vec<(String, String, Option<String>)>,
    /// The rows whose anchor actually changes.
    placements: Vec<crate::wire::SidebarPlacement>,
}

/// What the sidebar must store to show `new_rows`.
fn sidebar_update(
    state: &SidebarState,
    plan: &SidebarPlan,
    new_rows: &[SidebarRow],
) -> SidebarUpdate {
    let session_ids: Vec<String> = new_rows
        .iter()
        .filter_map(|row| row.agent_id().map(str::to_string))
        .collect();
    let current_after: BTreeMap<&str, Option<&str>> = plan
        .list_terminals
        .iter()
        .map(|terminal| (terminal.row_id.as_str(), terminal.after_agent.as_deref()))
        .collect();
    let mut first_tabs: Vec<String> = Vec::new();
    let mut anchors: Vec<(String, String, Option<String>)> = Vec::new();
    let mut after: Option<String> = None;
    for row in new_rows {
        match row {
            SidebarRow::Agent(id) => after = Some(id.clone()),
            SidebarRow::Terminal {
                row_id,
                terminal_id,
                ..
            } => {
                first_tabs.push(terminal_id.clone());
                anchors.push((row_id.clone(), terminal_id.clone(), after.clone()));
            }
        }
    }
    let listed: std::collections::HashSet<String> = first_tabs.iter().cloned().collect();
    let mut terminal_ids = first_tabs;
    terminal_ids.extend(
        state
            .terminals
            .iter()
            .filter(|terminal| !listed.contains(&terminal.id))
            .map(|terminal| terminal.id.clone()),
    );
    let placements = anchors
        .iter()
        .filter(|(row_id, _, anchor)| {
            current_after.get(row_id.as_str()).copied().flatten() != anchor.as_deref()
        })
        .map(
            |(_, terminal_id, after_agent)| crate::wire::SidebarPlacement {
                terminal_id: terminal_id.clone(),
                after_agent: after_agent.clone(),
            },
        )
        .collect();
    SidebarUpdate {
        session_ids,
        terminal_ids,
        anchors,
        placements,
    }
}

/// The terminal rows in the order `update` gives, with their new anchors.
fn terminal_rows_in_order(
    state: &SidebarState,
    plan: &SidebarPlan,
    update: &SidebarUpdate,
) -> Vec<ListTerminal> {
    let anchors: BTreeMap<&str, Option<&str>> = update
        .anchors
        .iter()
        .map(|(row_id, _, after)| (row_id.as_str(), after.as_deref()))
        .collect();
    let row_of = |terminal_id: &str| -> Option<&str> {
        state
            .terminals
            .iter()
            .find(|terminal| terminal.id == terminal_id)
            .map(|terminal| {
                terminal
                    .row
                    .as_ref()
                    .map_or(terminal.id.as_str(), |row| row.id.as_str())
            })
    };
    let mut ordered: Vec<ListTerminal> = Vec::new();
    for terminal_id in &update.terminal_ids {
        let Some(row_id) = row_of(terminal_id) else {
            continue;
        };
        let Some(folded) = plan
            .list_terminals
            .iter()
            .find(|terminal| terminal.row_id == row_id)
        else {
            continue;
        };
        if ordered.iter().any(|seen| seen.row_id == folded.row_id) {
            continue;
        }
        let mut folded = ListTerminal {
            row_id: folded.row_id.clone(),
            terminal_id: folded.terminal_id.clone(),
            tab_index: folded.tab_index,
            name: folded.name.clone(),
            created_at: folded.created_at,
            updated_at: folded.updated_at,
            busy: folded.busy,
            after_agent: folded.after_agent.clone(),
        };
        folded.after_agent = anchors
            .get(folded.row_id.as_str())
            .copied()
            .flatten()
            .map(str::to_string);
        ordered.push(folded);
    }
    ordered
}

/// The sidebar as `order_rows` will show it once `update` is applied.
fn predicted_rows(
    state: &SidebarState,
    plan: &SidebarPlan,
    update: &SidebarUpdate,
) -> Vec<SidebarRow> {
    let models_by_id: BTreeMap<&str, AgentSession> = state
        .sessions
        .iter()
        .map(|agent| (agent.id.as_str(), session_model(agent)))
        .collect();
    let models: Vec<AgentSession> = update
        .session_ids
        .iter()
        .filter_map(|id| models_by_id.get(id.as_str()).cloned())
        .collect();
    let ordered = terminal_rows_in_order(state, plan, update);
    let facts: Vec<TerminalRowFacts<'_>> = ordered
        .iter()
        .map(|terminal| TerminalRowFacts {
            name: &terminal.name,
            created_at: terminal.created_at,
            updated_at: terminal.updated_at,
            busy: terminal.busy,
            after_agent: terminal.after_agent.as_deref(),
        })
        .collect();
    let hot_by_id: BTreeMap<&str, bool> = state
        .sessions
        .iter()
        .map(|agent| (agent.id.as_str(), agent.activity.is_hot()))
        .collect();
    let terminal_by_id: BTreeMap<&str, bool> = state
        .sessions
        .iter()
        .map(|agent| (agent.id.as_str(), !agent.terminals.is_empty()))
        .collect();
    let rows = crate::flat_list::order_rows(
        &models,
        &facts,
        crate::flat_list::FlatSortMode::Manual,
        &AgentRowFacts {
            is_hot: &|index| {
                hot_by_id
                    .get(models[index].id.as_str())
                    .copied()
                    .unwrap_or(false)
            },
            is_visible: &|_| true,
            has_running_terminal: &|index| {
                terminal_by_id
                    .get(models[index].id.as_str())
                    .copied()
                    .unwrap_or(false)
            },
        },
        &|_| true,
    );
    rows.main
        .into_iter()
        .chain(rows.inactive.into_iter().map(FlatRow::Agent))
        .map(|row| match row {
            FlatRow::Agent(index) => SidebarRow::Agent(models[index].id.clone()),
            FlatRow::Terminal(index) => SidebarRow::Terminal {
                row_id: ordered[index].row_id.clone(),
                terminal_id: ordered[index].terminal_id.clone(),
                name: ordered[index].name.clone(),
            },
        })
        .collect()
}

/// The one request that applies a sidebar move, beside the lists it was read
/// from.
fn sidebar_body(state: &SidebarState, update: &SidebarUpdate, sort: &str) -> Value {
    json!({
        "expected_session_ids": state.sessions.iter().map(|agent| agent.id.clone()).collect::<Vec<_>>(),
        "expected_terminal_ids": state.terminals.iter().map(|terminal| terminal.id.clone()).collect::<Vec<_>>(),
        "expected_sort": state.sort,
        "session_ids": update.session_ids,
        "terminal_ids": update.terminal_ids,
        "placements": update.placements,
        "sort": sort,
    })
}

fn agent_words(name: &str) -> NoMoveWords {
    NoMoveWords {
        subject: format!("Agent {name}"),
        first: "at the top of the sidebar".to_string(),
        last: "at the bottom of the sidebar".to_string(),
        at: "in the sidebar".to_string(),
    }
}

fn terminal_words(name: &str) -> NoMoveWords {
    NoMoveWords {
        subject: name.to_string(),
        first: "at the top of the sidebar".to_string(),
        last: "at the bottom of the sidebar".to_string(),
        at: "in the sidebar".to_string(),
    }
}

fn project_words(name: &str) -> NoMoveWords {
    NoMoveWords {
        subject: format!("Project {name}"),
        first: "first among the projects".to_string(),
        last: "last among the projects".to_string(),
        at: "among the projects".to_string(),
    }
}

fn tab_words(label: &str, agent: &str) -> (String, String, String) {
    (
        format!("The {label} tab"),
        format!("at the start of agent {agent}'s tabs"),
        format!("at the end of agent {agent}'s tabs"),
    )
}

fn past_end_sidebar_at(position: usize, len: usize) -> CliError {
    CliError::new(
        Exit::Usage,
        format!(
            "The sidebar shows {len} rows, so position {position} is past the end. Use a position from 1 to {len}."
        ),
    )
}

fn past_end_projects(position: usize, len: usize) -> CliError {
    CliError::new(
        Exit::Usage,
        format!(
            "There are {len} projects, so position {position} is past the end. Use a position from 1 to {len}."
        ),
    )
}

fn past_end_tabs(agent: &str, position: usize, len: usize) -> CliError {
    let tabs = if len == 1 { "tab" } else { "tabs" };
    CliError::new(
        Exit::Usage,
        format!(
            "Agent {agent} has {len} {tabs}, so position {position} is past the end. Use a position from 1 to {len}."
        ),
    )
}

/// `dux agents move <agent> <to>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent, or `to` is a position past the sidebar's rows.
pub fn agents_move(client: &Client, query: &str, to: MoveTo) -> Result<Planned, CliError> {
    let state = sidebar_state(client)?;
    let plan = sidebar_plan(&state);
    let (from, name) = select_sidebar_row_agent(&state, &plan, query)?;
    let rows = plan.rows.len();
    let (index, update) = match sidebar_move(
        &state,
        &plan,
        from,
        to,
        &agent_words(&name),
        &format!("agent {name}"),
    )? {
        SidebarMove::Nothing(message) => return Ok(Planned::nothing(message)),
        SidebarMove::To { index, update } => (index, update),
    };
    let success = format!(
        "Moved agent {name} to position {} of {} in the sidebar. The sidebar is now in your own manual order.\n",
        index + 1,
        rows
    );
    Ok(Planned::new(
        format!(
            "Move agent {name} to position {} of {} in the sidebar",
            index + 1,
            rows
        ),
        Method::Post,
        "/api/v1/sidebar/order".to_string(),
        Some(sidebar_body(&state, &update, "manual")),
    )
    .saying(success)
    .stale(StaleKind::Sidebar))
}

/// `dux terminals move <terminal> <to>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// project or standalone terminal row, or `to` is a position past the sidebar's
/// rows.
pub fn terminals_move(client: &Client, query: &str, to: MoveTo) -> Result<Planned, CliError> {
    let state = sidebar_state(client)?;
    let plan = sidebar_plan(&state);
    let named_row = state
        .terminals
        .iter()
        .find(|terminal| terminal.row.as_ref().is_some_and(|row| row.id == query));
    let terminal = match named_row {
        Some(terminal) => terminal,
        None => output::select(
            "terminal",
            query,
            &state.terminals,
            |terminal| &terminal.id,
            |terminal| &terminal.label,
        )?,
    };
    let row_id = terminal
        .row
        .as_ref()
        .map_or(terminal.id.as_str(), |row| row.id.as_str());
    let shown = plan
        .rows
        .iter()
        .enumerate()
        .find_map(|(index, row)| match row {
            SidebarRow::Terminal {
                row_id: id, name, ..
            } if id == row_id => Some((index, name.clone())),
            SidebarRow::Agent(_) | SidebarRow::Terminal { .. } => None,
        });
    // Only an agent's own terminals have no row: they dock under the agent.
    let Some((from, name)) = shown else {
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "{} belongs to an agent, so it has no row of its own in the sidebar: it docks under the agent. Move the agent instead.",
                terminal.label
            ),
        ));
    };
    let rows = plan.rows.len();
    let (index, update) = match sidebar_move(
        &state,
        &plan,
        from,
        to,
        &terminal_words(&name),
        &name,
    )? {
        SidebarMove::Nothing(message) => return Ok(Planned::nothing(message)),
        SidebarMove::To { index, update } => (index, update),
    };
    let success = format!(
        "Moved {name} to position {} of {} in the sidebar. The sidebar is now in your own manual order.\n",
        index + 1,
        rows
    );
    Ok(Planned::new(
        format!(
            "Move {name} to position {} of {} in the sidebar",
            index + 1,
            rows
        ),
        Method::Post,
        "/api/v1/sidebar/order".to_string(),
        Some(sidebar_body(&state, &update, "manual")),
    )
    .saying(success)
    .stale(StaleKind::Sidebar))
}

/// `dux projects move <project> <to>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// project, or `to` is a position past the projects.
pub fn projects_move(client: &Client, query: &str, to: MoveTo) -> Result<Planned, CliError> {
    let listed = projects(client)?;
    let indexed: Vec<(usize, &Project)> = listed.iter().enumerate().collect();
    let &(from, project) = output::select(
        "project",
        query,
        &indexed,
        |(_, project)| &project.id,
        |(_, project)| &project.name,
    )?;
    let name = project.name.clone();
    let ids: Vec<String> = listed.iter().map(|project| project.id.clone()).collect();
    let Some((moved, index)) = moved(&ids, from, to, past_end_projects)? else {
        return Ok(Planned::nothing(no_move_sentence(
            &project_words(&name),
            ids.len(),
            to,
        )));
    };
    let success = format!(
        "Moved project {name} to position {} of {} among projects.\n",
        index + 1,
        moved.len()
    );
    Ok(Planned::new(
        format!(
            "Move project {name} to position {} of {} among projects",
            index + 1,
            moved.len()
        ),
        Method::Post,
        "/api/v1/projects/reorder".to_string(),
        Some(json!({ "project_ids": moved, "expected_project_ids": ids })),
    )
    .saying(success)
    .stale(StaleKind::Projects))
}

/// `dux agents tabs move <agent> <tab> <to>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `query` names no single
/// agent or the tab no single tab of it, or `to` is a position past its tabs.
pub fn tabs_move(
    client: &Client,
    query: &str,
    tab_query: &str,
    to: MoveTo,
    if_attached: IfAttached,
) -> Result<Planned, CliError> {
    let agent = find_sidebar_agent(client, query)?;
    let name = agent.name();
    let tab_ids: Vec<String> = agent.tabs.iter().map(|tab| tab.id.clone()).collect();
    let labelled: Vec<(usize, &Tab, String)> = agent
        .tabs
        .iter()
        .zip(agent.tab_labels())
        .enumerate()
        .map(|(index, (tab, label))| (index, tab, label))
        .collect();
    let (from, tab, label) = output::select(
        "tab",
        tab_query,
        &labelled,
        |(_, tab, _)| &tab.id,
        |(_, _, label)| label,
    )?;
    let (from, label) = (*from, label.clone());
    let moved_id = tab.id.clone();
    let Some((order, index)) = moved(&tab_ids, from, to, |position, len| {
        past_end_tabs(&name, position, len)
    })?
    else {
        if tab_ids.len() < 2 {
            return Ok(Planned::nothing(format!(
                "Agent {name} has only one tab, so there is nothing to move.\n"
            )));
        }
        let (subject, first, last) = tab_words(&label, &name);
        return Ok(Planned::nothing(no_move_sentence(
            &NoMoveWords {
                subject,
                first,
                last,
                at: String::new(),
            },
            tab_ids.len(),
            to,
        )));
    };
    let mut sentence = format!(
        "Moved the {label} tab to position {} of {} in agent {name}'s tabs.",
        index + 1,
        order.len()
    );
    if agent.slot_tab_id == moved_id {
        sentence
            .push_str(" It is still the agent's first tab, which starts and resumes the agent.");
    }
    Ok(Planned::new(
        format!(
            "Move the {label} tab to position {} of {} in agent {name}'s tabs",
            index + 1,
            order.len()
        ),
        Method::Post,
        format!("/api/v1/sessions/{}/tabs/reorder", segment(&agent.id)),
        Some(json!({ "tab_ids": order, "expected_tab_ids": tab_ids })),
    )
    .saying(sentence + "\n")
    .forced(if_attached)
    .stale(StaleKind::Tabs))
}

/// `dux agents sort <mode>`.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses.
pub fn agents_sort(client: &Client, mode: &str) -> Result<Planned, CliError> {
    let now: AgentSortRead = client.get_json("/api/v1/bootstrap")?;
    if now.agent_sort == mode {
        return Ok(Planned::nothing(format!(
            // quote-ok: a sort mode is not a listed kind of name.
            "The sidebar already sorts by \"{mode}\", so nothing changed.\n"
        )));
    }
    Ok(Planned::new(
        // quote-ok: a sort mode is not a listed kind of name.
        format!("Sort the sidebar by \"{mode}\""),
        Method::Post,
        "/api/v1/ui/agent-sort".to_string(),
        Some(json!({ "sort": mode })),
    ))
}

#[cfg(test)]
mod create_wait_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SENTENCE: &str = "An agent is already being created or forked.";
    const OTHER_RUNNING: &str = r#"{"id":"op-1","kind":"agent.create","state":"running","message":"","created":[],"removed":[],"parts":[]}"#;
    const OTHER_DONE: &str = r#"{"id":"op-1","kind":"agent.create","state":"succeeded","message":"Created agent first.","created":["s1"],"removed":[],"parts":[]}"#;
    const MINE_RUNNING: &str = r#"{"id":"op-2","kind":"agent.create","state":"running","message":"","created":[],"removed":[],"parts":[]}"#;
    const MINE_DONE: &str = r#"{"id":"op-2","kind":"agent.create","state":"succeeded","message":"Created agent second.","created":["s2"],"removed":[],"parts":[]}"#;
    /// A `409` refusal of a create, saying [`SENTENCE`]: the reason it states,
    /// and the operation it names as in the way.
    type Refusal = (&'static str, Option<&'static str>);
    const NAMED: Refusal = ("create-in-flight", Some("op-1"));
    const UNNAMED: Refusal = ("create-in-flight", None);

    /// What the stand-in answers: the n-th create POST gets `refusals[n]` (later ones are
    /// accepted with `accepted`), and the n-th read of operation op-1 gets `other[n]`
    /// (the last repeats).
    struct Script {
        refusals: Vec<Refusal>,
        other: Vec<(u16, &'static str)>,
        accepted: &'static str,
    }

    impl Script {
        fn new(refusals: Vec<Refusal>) -> Self {
            Self {
                refusals,
                other: vec![(200, OTHER_DONE)],
                accepted: MINE_DONE,
            }
        }
    }

    fn dux_running(
        dir: &Path,
        script: Script,
    ) -> (FakeDux, crate::lockfile::SingleInstanceLock, Client) {
        let socket = dir.join("dux.sock");
        let posts = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let fake = FakeDux::unix(&socket, move |seen| {
            if seen.path == "/api/v1/build" {
                return Reply::json(200, BUILD);
            }
            if seen.path.starts_with("/api/v1/operations/op-1") {
                let n = reads.fetch_add(1, Ordering::SeqCst);
                let (status, body) = script.other[n.min(script.other.len() - 1)];
                if status == 404 {
                    return Reply::with_headers(
                        404,
                        &[
                            (crate::answer::REASON_HEADER, "unknown".to_string()),
                            (crate::answer::SUBJECT_HEADER, "operation".to_string()),
                        ],
                        body,
                    );
                }
                if status == 400 {
                    return Reply::with_headers(
                        400,
                        &[(crate::answer::REASON_HEADER, "invalid".to_string())],
                        body,
                    );
                }
                return Reply::json(status, body);
            }
            if seen.path.starts_with("/api/v1/operations/op-2") {
                return Reply::json(200, MINE_RUNNING);
            }
            if seen.path == "/api/v1/projects" {
                return Reply::json(200, r#"[{"id":"p1","name":"app","path":"/src/app"}]"#);
            }
            if seen.path == "/api/v1/sessions?operation=1" {
                let n = posts.fetch_add(1, Ordering::SeqCst);
                return match script.refusals.get(n) {
                    Some(&(reason, operation)) => {
                        let mut headers = vec![("x-dux-reason", reason.to_string())];
                        if let Some(operation) = operation {
                            headers.push(("x-dux-operation", operation.to_string()));
                        }
                        let body = serde_json::json!({ "error": reason, "message": SENTENCE });
                        Reply::with_headers(409, &headers, &body.to_string())
                    }
                    None => Reply::json(202, script.accepted),
                };
            }
            Reply::json(404, "{}")
        });
        let lock_path = dir.join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        (fake, lock, client)
    }

    fn add(client: &Client) -> Planned {
        agents_add(
            client,
            NewAgent::Standalone {
                folder: "/work/f".to_string(),
                provider: None,
            },
            Some("second"),
            Path::new("/"),
        )
        .unwrap()
    }

    fn posts(fake: &FakeDux) -> usize {
        fake.seen()
            .iter()
            .filter(|seen| seen.path == "/api/v1/sessions?operation=1")
            .count()
    }

    #[test]
    fn a_pull_request_create_carries_the_agreement_to_a_review_copy() {
        let dir = private_dir();
        let (_fake, _lock, client) = dux_running(dir.path(), Script::new(vec![]));
        let body_for = |review_copy| {
            agents_add(
                &client,
                NewAgent::PullRequest {
                    project: "app".to_string(),
                    reference: "42".to_string(),
                    review_copy,
                },
                None,
                Path::new("/"),
            )
            .unwrap()
            .body
            .unwrap()
        };
        assert_eq!(body_for(ReviewCopy::Agreed)["review_copy"], true);
        assert_eq!(body_for(ReviewCopy::NotAgreed)["review_copy_by_flag"], true);
        assert_eq!(body_for(ReviewCopy::NotAgreed)["review_copy"], false);
    }

    #[test]
    fn a_create_refused_for_another_create_waits_for_it_and_tries_again() {
        let dir = private_dir();
        let (fake, _lock, client) = dux_running(dir.path(), Script::new(vec![NAMED]));
        let out = perform(&client, &add(&client), Some(Duration::from_secs(5))).unwrap();
        assert_eq!(out, "Created agent second.\ns2\n");
        assert_eq!(posts(&fake), 2);
        assert!(
            fake.seen()
                .iter()
                .any(|seen| seen.path.starts_with("/api/v1/operations/op-1")),
            "the other creation's operation was read"
        );
    }

    #[test]
    fn a_create_refused_for_another_create_without_an_operation_is_retried_until_accepted() {
        let dir = private_dir();
        let (fake, _lock, client) = dux_running(dir.path(), Script::new(vec![UNNAMED, UNNAMED]));
        let out = perform(&client, &add(&client), Some(Duration::from_secs(10))).unwrap();
        assert_eq!(out, "Created agent second.\ns2\n");
        assert_eq!(posts(&fake), 3);
    }

    /// Only the reason a refusal states makes the create wait: the same
    /// sentence stated as something else in the way is the command's refusal.
    #[test]
    fn a_refusal_worded_like_another_create_but_stated_otherwise_is_not_retried() {
        let dir = private_dir();
        let (fake, _lock, client) =
            dux_running(dir.path(), Script::new(vec![("in-the-way", None)]));
        let error = perform(&client, &add(&client), Some(Duration::from_secs(5))).unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(error.message, SENTENCE);
        assert_eq!(posts(&fake), 1);
    }

    #[test]
    fn with_no_wait_a_create_refused_for_another_create_is_not_retried() {
        let dir = private_dir();
        let (fake, _lock, client) = dux_running(dir.path(), Script::new(vec![NAMED]));
        let error = perform(&client, &add(&client), None).unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(error.message, SENTENCE);
        assert_eq!(posts(&fake), 1);
    }

    #[test]
    fn a_create_refused_again_after_waiting_fails_with_the_refusal() {
        let dir = private_dir();
        let (fake, _lock, client) = dux_running(dir.path(), Script::new(vec![NAMED, NAMED]));
        let error = perform(&client, &add(&client), Some(Duration::from_secs(5))).unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(error.message, SENTENCE);
        assert_eq!(posts(&fake), 2);
    }

    #[test]
    fn the_other_creation_counts_as_finished_only_when_the_dux_has_forgotten_it() {
        // Forgotten (404): finished, so the create goes ahead.
        let dir = private_dir();
        let mut script = Script::new(vec![NAMED]);
        script.other = vec![(404, r#"{"error":"unknown_operation"}"#)];
        let (fake, _lock, client) = dux_running(dir.path(), script);
        assert!(perform(&client, &add(&client), Some(Duration::from_secs(5))).is_ok());
        assert_eq!(posts(&fake), 2);

        // A server error is read again within the time, then the answer counts.
        let dir = private_dir();
        let mut script = Script::new(vec![NAMED]);
        script.other = vec![(500, "boom"), (200, OTHER_DONE)];
        let (fake, _lock, client) = dux_running(dir.path(), script);
        assert!(perform(&client, &add(&client), Some(Duration::from_secs(5))).is_ok());
        assert_eq!(posts(&fake), 2);

        // Any other refusal of the read is the command's error, and nothing is sent again.
        let dir = private_dir();
        let mut script = Script::new(vec![NAMED]);
        script.other = vec![(400, r#"{"error":"invalid","message":"bad request"}"#)];
        let (fake, _lock, client) = dux_running(dir.path(), script);
        let error = perform(&client, &add(&client), Some(Duration::from_secs(5))).unwrap_err();
        assert_eq!(error.exit, Exit::Failed);
        assert_eq!(error.message, "bad request");
        assert_eq!(posts(&fake), 1);
    }

    #[test]
    fn waiting_for_the_other_creation_comes_out_of_the_one_time_the_command_has() {
        // The other creation takes about 0.75 s of a 3 s wait; the new agent then
        // never finishes. Its wait gets what is left, so the command ends near
        // 3 s in all, not near 3.75 s. The spare seconds absorb a slow machine.
        let dir = private_dir();
        let mut script = Script::new(vec![NAMED]);
        script.other = vec![
            (200, OTHER_RUNNING),
            (200, OTHER_RUNNING),
            (200, OTHER_RUNNING),
            (200, OTHER_DONE),
        ];
        script.accepted = MINE_RUNNING;
        let (_fake, _lock, client) = dux_running(dir.path(), script);
        let started = Instant::now();
        let error = perform(&client, &add(&client), Some(Duration::from_secs(3))).unwrap_err();
        assert_eq!(error.exit, Exit::Unknown);
        assert!(
            started.elapsed() < Duration::from_millis(3600),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn no_create_is_started_once_the_time_has_run_out() {
        // The other creation outlasts the 1 s wait: this one never started, so the
        // command ends refused, with the refusal, and sends no second create.
        let dir = private_dir();
        let mut script = Script::new(vec![NAMED]);
        script.other = vec![(200, OTHER_RUNNING)];
        let (fake, _lock, client) = dux_running(dir.path(), script);
        let error = perform(&client, &add(&client), Some(Duration::from_secs(1))).unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(error.message, SENTENCE);
        assert_eq!(posts(&fake), 1);

        // The same with no operation named: it gives up with the refusal.
        let dir = private_dir();
        let (fake, _lock, client) = dux_running(dir.path(), Script::new(vec![UNNAMED; 100]));
        let started = Instant::now();
        let error = perform(&client, &add(&client), Some(Duration::from_secs(1))).unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert!(started.elapsed() < Duration::from_millis(1400));
        assert!(posts(&fake) <= 3, "{} creates", posts(&fake));
    }
}

#[cfg(test)]
mod pull_request_anywhere_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};

    const NEEDED: &str = r#"{"state":"needed","reason":"busy","branch":"fix","copy_branch":"fix-review","warning":["Branch ",{"name":"fix","quoted":true}," is busy, so the agent would work on a review copy."]}"#;
    const NO_NAME: &str = r#"{"state":"no_free_name","reason":"busy","branch":"fix","message":["Every review name is taken. Type another name for the agent from PR #5."]}"#;
    const NOT_NEEDED: &str = r#"{"state":"not_needed"}"#;
    const FREE_FOLDER: &str = r#"{"state":"free","path":"/srv/src/other"}"#;
    const CHECKOUT_NEEDED: &str = r#"{"state":"checkout","path":"/work/other","review_copy":{"state":"needed","reason":"diverged","branch":"fix","copy_branch":"fix-review","warning":["Folder copy needed."]}}"#;
    const CHECKOUT_PLAIN: &str = r#"{"state":"checkout","path":"/work/other"}"#;

    fn resolve_reply(projects: &str, clone: Option<&str>, unavailable: Option<&str>) -> String {
        let clone = clone
            .map_or_default(|review| {
                format!(
                    r#","clone":{{"address":"git@github.com:octo/other.git","host":"github.com","owner_repo":"octo/other","number":5,"title":"T","state":"OPEN","head_branch":"fix","head_oid":"abc","review_copy":{review}}}"#
                )
            });
        let unavailable =
            unavailable.map_or_default(|why| format!(r#","clone_unavailable":"{why}""#));
        format!(
            r#"{{"repository":"github.com/octo/other","number":5,"projects":{projects},"uninspected_count":0,"uninspected_summary":null{clone}{unavailable}}}"#
        )
    }

    /// A dux whose resolve answers `resolve`, whose folder check answers
    /// `folder`, and whose start folder is /srv/src.
    fn dux(resolve: String, folder: &'static str) -> Running {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/pull-requests/resolve" => Reply::json(200, &resolve),
            "/api/v1/pull-requests/clone-destination" => Reply::json(200, folder),
            "/api/v1/browse" => Reply::json(200, r#"{"path":"/srv/src","entries":[]}"#),
            "/api/v1/projects" => {
                Reply::json(200, r#"[{"id":"p1","name":"app","path":"/src/app"}]"#)
            }
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        Running {
            fake,
            client,
            _lock: lock,
            _dir: dir,
        }
    }

    struct Running {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    impl Running {
        fn plan(
            &self,
            path: Option<&str>,
            review_copy: ReviewCopy,
            name: Option<&str>,
        ) -> Result<Planned, CliError> {
            self.plan_for("octo/other#5", path, review_copy, name)
        }

        fn plan_for(
            &self,
            reference: &str,
            path: Option<&str>,
            review_copy: ReviewCopy,
            name: Option<&str>,
        ) -> Result<Planned, CliError> {
            agents_add(
                &self.client,
                NewAgent::PullRequestAnywhere {
                    reference: reference.to_string(),
                    path: path.map(str::to_string),
                    review_copy,
                },
                name,
                Path::new("/"),
            )
        }
    }

    fn free(review: &str) -> String {
        resolve_reply("[]", Some(review), None)
    }

    #[test]
    fn a_bare_number_is_refused_before_anything_is_sent() {
        let dux = dux(free(NOT_NEEDED), FREE_FOLDER);
        let error = dux
            .plan_for(" #42 ", None, ReviewCopy::NotAgreed, None)
            .err()
            .unwrap();
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(
            error.message,
            "A pull request number on its own does not say which repository it is in. Pass a link or owner/repo#123, or add --project to choose one."
        );
        assert!(
            dux.fake
                .seen()
                .iter()
                .all(|seen| seen.path == "/api/v1/build")
        );
    }

    #[test]
    fn a_free_folder_is_cloned_into_the_start_folder_and_the_flag_is_not_given() {
        let dux = dux(free(NOT_NEEDED), FREE_FOLDER);
        let planned = dux.plan(None, ReviewCopy::NotAgreed, Some("mine")).unwrap();
        assert_eq!(
            planned.question,
            "Clone git@github.com:octo/other.git into /srv/src/other and create agent mine from pull request octo/other#5"
        );
        assert_eq!(planned.notice, None);
        let body = planned.body.unwrap();
        assert_eq!(body["path"], "/srv/src/other");
        assert_eq!(body["agent_name"], "mine");
        assert_eq!(body["add_existing"], false);
        assert_eq!(
            body["pull_request"],
            json!({"host":"github.com","owner_repo":"octo/other","number":5})
        );
        assert_eq!(body["review_copy_by_flag"], true);
        assert_eq!(body["review_copy"], false);
        let check = dux
            .fake
            .seen()
            .into_iter()
            .find(|seen| seen.path.ends_with("clone-destination"))
            .unwrap();
        let sent: Value = serde_json::from_str(&check.body).unwrap();
        assert_eq!(sent["path"], "/srv/src/other");
        assert_eq!(sent["head_branch"], "fix");
        assert_eq!(sent["head_oid"], "abc");
        assert_eq!(sent["number"], 5);
    }

    #[test]
    fn an_unnamed_agent_omits_its_name_and_a_checkout_is_added() {
        let dux = dux(free(NOT_NEEDED), CHECKOUT_PLAIN);
        let planned = dux
            .plan(Some("/work/other"), ReviewCopy::NotAgreed, None)
            .unwrap();
        assert_eq!(
            planned.question,
            "Add the folder /work/other as a project and create an agent from pull request octo/other#5"
        );
        let body = planned.body.unwrap();
        assert_eq!(body["add_existing"], true);
        assert!(body.get("agent_name").is_none_or(Value::is_null));
    }

    #[test]
    fn a_needed_review_copy_is_refused_without_the_flag_and_said_with_it() {
        let dux = dux(free(NEEDED), FREE_FOLDER);
        let refused = dux.plan(None, ReviewCopy::NotAgreed, None).err().unwrap();
        assert_eq!(refused.exit, Exit::Refused);
        assert_eq!(
            refused.message,
            "Branch \"fix\" is busy, so the agent would work on a review copy. To go ahead anyway, run the command again with --review-copy. Nothing was cloned."
        );
        let agreed = dux.plan(None, ReviewCopy::Agreed, Some("fix")).unwrap();
        assert_eq!(
            agreed.notice.as_deref(),
            Some("Branch \"fix\" is busy, so the agent would work on a review copy.")
        );
        assert_eq!(agreed.body.as_ref().unwrap()["review_copy"], true);
    }

    #[test]
    fn a_checkout_answer_replaces_the_offers_and_words_the_add() {
        // The checkout says nothing about a copy, so the offer's warning no
        // longer applies.
        let plain = dux(free(NEEDED), CHECKOUT_PLAIN);
        assert!(
            plain
                .plan(Some("/work/other"), ReviewCopy::NotAgreed, None)
                .is_ok()
        );
        let needed = dux(free(NOT_NEEDED), CHECKOUT_NEEDED);
        let refused = needed
            .plan(Some("/work/other"), ReviewCopy::NotAgreed, None)
            .err()
            .unwrap();
        assert_eq!(
            refused.message,
            "Folder copy needed. To go ahead anyway, run the command again with --review-copy. Nothing was added."
        );
    }

    /// A project list git cannot read, and a relative `--path` for another
    /// machine, are said as what failed instead of as a folder that is already
    /// a checkout.
    #[test]
    fn an_unread_project_list_or_relative_path_is_said_instead_of_already_a_checkout() {
        let resolve = resolve_reply(r#"[{"id":"p1","name":"app"}]"#, None, None);
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let for_unix = resolve.clone();
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/pull-requests/resolve" => Reply::json(200, &for_unix),
            "/api/v1/projects" => {
                Reply::json(500, r#"{"message":"The project list could not be read."}"#)
            }
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let add = |path: &str| {
            agents_add(
                &client,
                NewAgent::PullRequestAnywhere {
                    reference: "octo/other#5".to_string(),
                    path: Some(path.to_string()),
                    review_copy: ReviewCopy::NotAgreed,
                },
                None,
                Path::new("/"),
            )
            .unwrap_err()
        };
        let refused = add("/x");
        assert!(
            refused
                .message
                .contains("The project list could not be read"),
            "{}",
            refused.message
        );

        let (_fake, addr) = FakeDux::tcp(move |seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":false,"required_here":false,"signed_in":true}"#,
            ),
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/pull-requests/resolve" => Reply::json(200, &resolve),
            "/api/v1/projects" => {
                Reply::json(200, r#"[{"id":"p1","name":"app","path":"/src/app"}]"#)
            }
            _ => Reply::json(404, "{}"),
        });
        let remote = crate::client::remotes::Remote {
            url: format!("http://{addr}"),
            insecure: true,
            token: None,
            instance: None,
        };
        let remote_client = connect(
            &Target::Remote {
                name: "work".to_string(),
                remote,
            },
            Path::new("/nonexistent/dux.lock"),
        )
        .unwrap();
        let refused = agents_add(
            &remote_client,
            NewAgent::PullRequestAnywhere {
                reference: "octo/other#5".to_string(),
                path: Some("x".to_string()),
                review_copy: ReviewCopy::NotAgreed,
            },
            None,
            Path::new("/"),
        )
        .unwrap_err();
        assert_eq!(refused.exit, Exit::Usage);
        assert!(
            refused.message.contains("x is a relative path"),
            "{}",
            refused.message
        );
    }

    #[test]
    fn a_typed_name_skips_the_review_copy_rules_and_no_free_name_refuses() {
        let needed = dux(free(NEEDED), FREE_FOLDER);
        assert!(
            needed
                .plan(None, ReviewCopy::NotAgreed, Some("other-name"))
                .is_ok()
        );
        let none = dux(free(NO_NAME), FREE_FOLDER);
        let refused = none.plan(None, ReviewCopy::Agreed, None).err().unwrap();
        assert_eq!(
            refused.message,
            "Every review name is taken. Type another name for the agent from PR #5. Nothing was cloned."
        );
        assert!(
            none.plan(None, ReviewCopy::NotAgreed, Some("elsewhere"))
                .is_ok()
        );
    }

    #[test]
    fn a_typed_name_spelled_like_a_copy_is_asked_about_and_names_are_trimmed() {
        let clone = dux(free(NOT_NEEDED), FREE_FOLDER);
        let refused = clone
            .plan(None, ReviewCopy::NotAgreed, Some(" fix-review "))
            .err()
            .unwrap();
        assert_eq!(refused.exit, Exit::Refused);
        assert!(
            refused.message.ends_with(
                " To go ahead anyway, run the command again with --review-copy. Nothing was cloned."
            ),
            "{}",
            refused.message
        );
        let agreed = clone
            .plan(None, ReviewCopy::Agreed, Some("fix-review"))
            .unwrap();
        assert!(agreed.notice.is_some());
        // Spaces around the branch's own name do not make it another name.
        let offered = dux(free(NEEDED), FREE_FOLDER);
        assert!(
            offered
                .plan(None, ReviewCopy::NotAgreed, Some(" fix "))
                .is_err()
        );
        // An add cannot tell whether a branch of that name exists, so the
        // server asks.
        let add = dux(free(NOT_NEEDED), CHECKOUT_PLAIN);
        assert!(
            add.plan(
                Some("/work/other"),
                ReviewCopy::NotAgreed,
                Some("fix-review")
            )
            .is_ok()
        );
    }

    #[test]
    fn an_incomplete_check_of_projects_is_said_before_the_clone_is_asked() {
        let reply = resolve_reply("[]", Some(NOT_NEEDED), None).replace(
            r#""uninspected_summary":null"#,
            r#""uninspected_summary":"1 has an address dux could not read""#,
        );
        let dux = dux(reply, FREE_FOLDER);
        let planned = dux.plan(None, ReviewCopy::NotAgreed, None).unwrap();
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "dux could not find a checked project for github.com/octo/other. dux could not check every project (1 has an address dux could not read), so one of them may already be a checkout of it. dux will clone it, add it as a project, and create the agent from pull request #5."
            )
        );
    }

    #[test]
    fn matching_projects_and_a_failed_lookup_have_their_own_refusals() {
        let one = dux(
            resolve_reply(r#"[{"id":"p1","name":"app"}]"#, None, None),
            FREE_FOLDER,
        );
        let planned = one.plan(None, ReviewCopy::NotAgreed, None).unwrap();
        assert_eq!(
            planned.question,
            "Create an agent from pull request octo/other#5 in project app"
        );
        assert_eq!(planned.body.unwrap()["project_id"], "p1");
        // The folder of the project itself is not a different folder.
        assert!(
            one.plan(Some("/src/app"), ReviewCopy::NotAgreed, None)
                .is_ok()
        );
        let refused = one
            .plan(Some("/x"), ReviewCopy::NotAgreed, None)
            .err()
            .unwrap();
        assert_eq!(
            refused.message,
            "github.com/octo/other is already a checkout in project app, so there is nothing to clone or add at /x. Drop --path to create the agent in that project."
        );

        let two = dux(
            resolve_reply(
                r#"[{"id":"p1","name":"app"},{"id":"p2","name":"app2"}]"#,
                None,
                None,
            ),
            FREE_FOLDER,
        );
        let refused = two.plan(None, ReviewCopy::NotAgreed, None).err().unwrap();
        assert_eq!(
            refused.message,
            "github.com/octo/other is checked out in more than one project (app, app2); add --project to choose one."
        );

        let none = dux(
            resolve_reply("[]", None, Some("Failed to resolve PR #5.")),
            FREE_FOLDER,
        );
        let refused = none.plan(None, ReviewCopy::NotAgreed, None).err().unwrap();
        assert_eq!(
            refused.message,
            "No project in dux is a checkout of github.com/octo/other. dux could not look the pull request up to offer a clone: Failed to resolve PR #5. Add --project to choose one."
        );
        let unpunctuated = dux(
            resolve_reply("[]", None, Some("gh did not answer")),
            FREE_FOLDER,
        );
        let refused = unpunctuated
            .plan(None, ReviewCopy::NotAgreed, None)
            .err()
            .unwrap();
        assert!(
            refused
                .message
                .ends_with("gh did not answer. Add --project to choose one."),
            "{}",
            refused.message
        );
    }
}

#[cfg(test)]
mod agents_rm_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};

    const AGENTS: &str = r#"[{"id":"a1","title":"feat","provider":"claude","status":"detached","workspace":{"kind":"managed","project_id":"p1","branch_name":"main","worktree_path":"/wt/feat"}}]"#;

    /// A start is refused while another device drives the agent, so the flag
    /// that goes ahead anyway has to reach the dux on it.
    #[test]
    fn a_start_told_to_go_ahead_over_whoever_is_connected_says_so_to_the_dux() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/sessions" => Reply::json(200, AGENTS),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();

        let plain = agents_start(&client, "feat", Force::Polite, IfAttached::Refuse).unwrap();
        assert_eq!(plain.path, "/api/v1/sessions/a1/reconnect");
        let forced = agents_start(&client, "feat", Force::Polite, IfAttached::GoAhead).unwrap();
        assert_eq!(
            forced.path,
            "/api/v1/sessions/a1/reconnect?force_connected=true"
        );
    }

    /// `dux agents rm` against a dux whose branch offer answers `offer`.
    fn plan(offer: &'static str, delete: Option<bool>, others: Option<bool>) -> Planned {
        plan_with(offer, Worktrees::Delete, delete, others)
    }

    fn plan_with(
        offer: &'static str,
        worktree: Worktrees,
        delete: Option<bool>,
        others: Option<bool>,
    ) -> Planned {
        try_plan(offer, worktree, delete, others).unwrap()
    }

    fn try_plan(
        offer: &'static str,
        worktree: Worktrees,
        delete: Option<bool>,
        others: Option<bool>,
    ) -> Result<Planned, CliError> {
        try_plan_reading(offer, worktree, delete, others).0
    }

    /// The plan, and every path it asked the running dux for. The file
    /// count's own route answers the offer's two count fields.
    fn try_plan_reading(
        offer: &'static str,
        worktree: Worktrees,
        delete: Option<bool>,
        others: Option<bool>,
    ) -> (Result<Planned, CliError>, Vec<String>) {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/sessions" => Reply::json(200, AGENTS),
            "/api/v1/sessions/a1/branch-unpushed" | "/api/v1/sessions/a1/uncommitted-files" => {
                Reply::json(200, offer)
            }
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let planned = agents_rm(
            &client,
            "feat",
            worktree,
            delete,
            others,
            None,
            IfAttached::Refuse,
        );
        let paths = fake.seen().into_iter().map(|seen| seen.path).collect();
        (planned, paths)
    }

    /// The delete question says what the server will do with a standalone
    /// agent's folder: a folder dux created goes unless kept, and a folder the
    /// user chose stays unless deleting it was asked for (which the server
    /// refuses).
    #[test]
    fn the_delete_question_says_what_becomes_of_the_folder() {
        let folder = |created_by_dux| Workspace::Folder {
            folder_path: "/home/me/.config/dux/agents/otter".to_string(),
            folder_label: "~/.config/dux/agents/otter".to_string(),
            created_by_dux,
        };
        let deleting = ", deleting its folder ~/.config/dux/agents/otter with everything in it";
        let keeping = ", keeping its folder ~/.config/dux/agents/otter";
        let nobody = FolderUsers::Nobody;
        assert_eq!(folder_clause(&folder(true), None, &nobody), deleting);
        assert_eq!(folder_clause(&folder(true), Some(false), &nobody), keeping);
        assert_eq!(folder_clause(&folder(false), None, &nobody), keeping);
        assert_eq!(folder_clause(&folder(false), Some(true), &nobody), deleting);
        // Another agent in the folder dux created keeps it, however the delete asks.
        let shared =
            ", keeping its folder ~/.config/dux/agents/otter, which agent heron still uses";
        let heron = FolderUsers::Agent("heron".to_string());
        assert_eq!(folder_clause(&folder(true), None, &heron), shared);
        assert_eq!(folder_clause(&folder(true), Some(true), &heron), shared);
        assert_eq!(folder_clause(&folder(true), Some(false), &heron), keeping);
        let managed = Workspace::Managed {
            project_id: "p".to_string(),
            branch_name: "b".to_string(),
            worktree_path: "/w".to_string(),
            worktree_label: None,
            recreate: None,
            recreate_refused: None,
        };
        assert_eq!(folder_clause(&managed, None, &nobody), "");
    }

    /// The delete question for an agent whose folder dux created names the
    /// other agent that keeps it, as the running dux reads it.
    #[test]
    fn the_delete_question_names_the_agent_that_keeps_a_shared_folder() {
        const FOLDER_AGENT: &str = r#"[{"id":"a1","title":"otter","provider":"claude","status":"detached","workspace":{"kind":"folder","folder_path":"/home/me/.config/dux/agents/otter","folder_label":"~/.config/dux/agents/otter","created_by_dux":true}}]"#;
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/sessions" => Reply::json(200, FOLDER_AGENT),
            "/api/v1/sessions/a1/folder-files" => Reply::json(
                200,
                r#"{"created_by_dux":true,"files":null,"shared_with":"heron"}"#,
            ),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let planned = agents_rm(
            &client,
            "otter",
            Worktrees::Keep,
            None,
            None,
            None,
            IfAttached::Refuse,
        )
        .unwrap();
        assert!(
            planned.question.ends_with(
                ", keeping its folder ~/.config/dux/agents/otter, which agent heron still uses"
            ),
            "{}",
            planned.question
        );
    }

    /// When the running dux cannot say who uses the folder dux created, the
    /// delete question says so and does not promise that the folder goes.
    #[test]
    fn the_delete_question_says_when_it_cannot_learn_who_uses_the_folder() {
        const FOLDER_AGENT: &str = r#"[{"id":"a1","title":"otter","provider":"claude","status":"detached","workspace":{"kind":"folder","folder_path":"/home/me/.config/dux/agents/otter","folder_label":"~/.config/dux/agents/otter","created_by_dux":true}}]"#;
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/sessions" => Reply::json(200, FOLDER_AGENT),
            _ => Reply::json(500, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let planned = agents_rm(
            &client,
            "otter",
            Worktrees::Keep,
            None,
            None,
            None,
            IfAttached::Refuse,
        )
        .unwrap();
        assert!(
            planned.question.ends_with(
                ", deleting its folder ~/.config/dux/agents/otter with everything in it unless \
                 another agent still uses it, which dux could not learn"
            ),
            "{}",
            planned.question
        );
    }

    /// A workspace answers the project question by its kind: a managed
    /// worktree belongs to the project it was made for, and a standalone
    /// folder belongs to none, whatever id is asked about.
    #[test]
    fn a_workspace_belongs_only_to_the_project_whose_worktree_it_is() {
        let managed = Workspace::Managed {
            project_id: "p1".to_string(),
            branch_name: "b".to_string(),
            worktree_path: "/w".to_string(),
            worktree_label: None,
            recreate: None,
            recreate_refused: None,
        };
        let chosen = Workspace::Folder {
            folder_path: "/f".to_string(),
            folder_label: "~".to_string(),
            created_by_dux: false,
        };
        assert!(managed.is_managed());
        assert!(managed.belongs_to_project("p1"));
        assert!(!managed.belongs_to_project("p2"));
        assert!(!chosen.is_managed());
        assert!(!chosen.belongs_to_project("p1"));
    }

    /// The project's own branch is offered in no box: the command line says
    /// so, sends what the dialogs send, and deletes nothing it would cover.
    #[test]
    fn delete_branch_on_the_projects_own_branch_says_so_and_sends_not_offered() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"main","current":null,"others":[],"protected":["main"]}"#,
            Some(true),
            Some(true),
        );
        assert!(
            planned
                .question
                .ends_with(", keeping the project's own branch main"),
            "{}",
            planned.question
        );
        let body = planned.body.unwrap();
        assert_eq!(body["branches"]["current"]["unchecked"], "not_offered");
        assert_eq!(body["branches"]["others"]["unchecked"], "not_offered");
        assert_eq!(
            planned.notice.as_deref(),
            Some("It was on no other branch to delete."),
            "nothing is deleted, so nothing is lost"
        );
    }

    /// The agent on its dux-made `agent-x` (3 commits of its own) that also
    /// visited `spike`: `--delete-other-branches` alone leaves the first box at
    /// the default the dialogs show, ticked, so the question names `agent-x`
    /// too and the line before it counts what deleting both loses.
    #[test]
    fn one_delete_flag_answers_the_other_box_at_the_dialogs_default() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"dux"},
               "current_unpushed":{"count":3,"has_remote_refs":true},
               "others":[{"name":"spike","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"after"}],
               "others_unpushed":{"count":1,"has_remote_refs":true},
               "both_unpushed":{"count":4,"has_remote_refs":true},"protected":[]}"#,
            None,
            Some(true),
        );
        assert!(
            planned.question.contains(", deleting its branch agent-x")
                && planned
                    .question
                    .contains(", deleting the other branch it was on: spike"),
            "{}",
            planned.question
        );
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "Deleting agent-x and spike loses 4 commits that are on no remote and no branch \
                 that stays."
            )
        );
        let body = planned.body.unwrap();
        assert_eq!(
            body["branches"]["current"]["branches"][0]["name"],
            "agent-x"
        );
        assert_eq!(body["branches"]["others"]["branches"][0]["name"], "spike");
    }

    /// After a switch onto `drifted`, `--delete-branch` alone leaves the
    /// second box at its default: ticked, since dux made `agent-x`.
    #[test]
    fn delete_branch_alone_after_a_switch_also_answers_the_second_box() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"drifted","current":{"name":"drifted","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"after"},
               "current_unpushed":{"count":1,"has_remote_refs":true},
               "others":[{"name":"agent-x","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"dux"}],
               "others_unpushed":{"count":0,"has_remote_refs":true},
               "both_unpushed":{"count":4,"has_remote_refs":true},"protected":[]}"#,
            Some(true),
            None,
        );
        assert!(
            planned
                .question
                .contains(", deleting the other branch it was on: agent-x"),
            "{}",
            planned.question
        );
        assert!(
            planned
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("loses 4 commits")),
            "{:?}",
            planned.notice
        );
        assert_eq!(
            planned.body.unwrap()["branches"]["others"]["branches"][0]["name"],
            "agent-x"
        );
    }

    /// `--keep-other-branches` alone keeps the other branches and leaves the
    /// first box at the default the dialogs show: ticked over the branch dux
    /// made, so the question names it as deleted.
    #[test]
    fn a_keep_flag_alone_answers_the_other_box_at_the_dialogs_default() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"dux"},
               "current_unpushed":{"count":3,"has_remote_refs":true},
               "others":[{"name":"spike","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"dux"}],
               "others_unpushed":{"count":1,"has_remote_refs":true},
               "both_unpushed":{"count":4,"has_remote_refs":true},"protected":[]}"#,
            None,
            Some(false),
        );
        assert!(
            planned.question.contains(", deleting its branch agent-x")
                && planned
                    .question
                    .contains(", keeping the other branch it was on: spike"),
            "{}",
            planned.question
        );
        assert!(!planned.path.contains("delete_branch="), "{}", planned.path);
        let body = planned.body.unwrap();
        assert_eq!(body["branches"]["current"]["delete"], true);
        assert_eq!(body["branches"]["others"]["delete"], false);
        assert_eq!(body["branches"]["others"]["offered"][0], "spike");
    }

    /// Deleting the worktree says first, in the delete dialogs' words, how
    /// many of its files are not committed, with or without a branch flag,
    /// and that dux could not look when the running dux says so. With no
    /// flag the count is read on its own: the branch offer would record the
    /// branches the agent was on and change what the delete says about them.
    #[test]
    fn deleting_the_worktree_says_how_many_uncommitted_files_go_with_it() {
        let (unflagged, asked) = try_plan_reading(
            r#"{"uncommitted_files":2,"others":[]}"#,
            Worktrees::Delete,
            None,
            None,
        );
        let unflagged = unflagged.unwrap();
        assert_eq!(
            unflagged.notice.as_deref(),
            Some("2 files in feat aren't committed and will be deleted.")
        );
        assert!(unflagged.body.is_none(), "no flag still sends no answers");
        assert!(
            asked
                .iter()
                .any(|path| path == "/api/v1/sessions/a1/uncommitted-files")
                && !asked.iter().any(|path| path.contains("branch-unpushed")),
            "with no branch flag no branch is read: {asked:?}"
        );

        let flagged = plan(
            r#"{"uncommitted_files":1,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"dux"},
               "current_unpushed":{"count":3,"has_remote_refs":true},"others":[],"protected":[]}"#,
            Some(true),
            None,
        );
        assert_eq!(
            flagged.notice.as_deref(),
            Some(
                "1 file in feat isn't committed and will be deleted. Deleting agent-x loses 3 \
                 commits that are on no remote and no branch that stays."
            )
        );

        let failed = plan(
            r#"{"uncommitted_files_error":"git timed out","others":[]}"#,
            None,
            None,
        );
        assert_eq!(
            failed.notice.as_deref(),
            Some(
                "dux could not look for uncommitted files in feat (git timed out); check it \
                 before deleting it."
            )
        );
    }

    /// A worktree that stays keeps every branch: a keep flag without
    /// --delete-worktree reads nothing and sends the older answer.
    #[test]
    fn a_keep_flag_with_the_worktree_staying_reads_nothing() {
        let planned = plan_with("{}", Worktrees::Keep, Some(false), None);
        assert!(planned.body.is_none());
        assert!(
            planned.path.ends_with("&delete_branch=false"),
            "{}",
            planned.path
        );
    }

    /// The branch the agent is on could not be read: the first box says so,
    /// and the question says that branch is kept.
    #[test]
    fn a_current_branch_that_could_not_be_read_is_named_as_kept() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"agent-x","current":null,"others":[],"protected":[]}"#,
            None,
            Some(false),
        );
        assert!(
            planned.question.ends_with(", keeping its branch agent-x"),
            "{}",
            planned.question
        );
        let body = planned.body.unwrap();
        assert_eq!(body["branches"]["current"]["unchecked"], "failed");
    }

    /// Both boxes ticked: the line before the question counts what deleting
    /// both loses, not either box's own count.
    #[test]
    fn the_notice_counts_what_the_ticked_boxes_lose_together() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"drifted","current":{"name":"drifted","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"after"},
               "current_unpushed":{"count":1,"has_remote_refs":true},
               "others":[{"name":"born","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"dux"}],
               "others_unpushed":{"count":0,"has_remote_refs":true},
               "both_unpushed":{"count":4,"has_remote_refs":true},"protected":[]}"#,
            Some(true),
            Some(true),
        );
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "Deleting drifted and born loses 4 commits that are on no remote and no branch \
                 that stays."
            )
        );
        let body = planned.body.unwrap();
        assert_eq!(body["branches"]["others"]["offered"][0], "born");
        assert_eq!(
            body["branches"]["current"]["branches"][0]["name"],
            "drifted"
        );
    }
    /// Ticked boxes that lose no commit leave nothing to say before the
    /// question.
    #[test]
    fn the_notice_is_absent_when_the_ticked_boxes_lose_nothing() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"drifted","current":{"name":"drifted","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"after"},
               "current_unpushed":{"count":0,"has_remote_refs":true},
               "others":[{"name":"born","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"dux"}],
               "others_unpushed":{"count":0,"has_remote_refs":true},
               "both_unpushed":{"count":0,"has_remote_refs":true},"protected":[]}"#,
            Some(true),
            Some(true),
        );
        assert_eq!(planned.notice, None);
    }

    /// git could not count what the first box loses: as in the dialogs, it is
    /// sent as a failed check whatever its default, the question names its
    /// branch as kept, and the line before it says why in the dialogs' words.
    #[test]
    fn a_box_whose_count_failed_is_kept_and_says_why() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"dux"},
               "current_unpushed_error":"git timed out",
               "others":[{"name":"spike","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"dux"}],
               "others_unpushed":{"count":1,"has_remote_refs":true},
               "both_unpushed":{"count":4,"has_remote_refs":true},"protected":[]}"#,
            None,
            Some(true),
        );
        assert!(
            planned.question.contains(", keeping its branch agent-x")
                && planned
                    .question
                    .contains(", deleting the other branch it was on: spike"),
            "{}",
            planned.question
        );
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "dux could not count the unpushed commits on agent-x (git timed out); check it \
                 before deleting it. Deleting spike loses 1 commit that is on no remote and no \
                 branch that stays."
            )
        );
        let body = planned.body.unwrap();
        assert_eq!(body["branches"]["current"]["unchecked"], "failed");
        assert_eq!(body["branches"]["current"]["delete"], false);
        assert_eq!(body["branches"]["others"]["delete"], true);
    }

    /// A joint count that failed leaves neither box answerable, so an explicit
    /// keep is no refusal and both branches are named as kept.
    #[test]
    fn a_failed_joint_count_keeps_both_boxes() {
        let planned = plan(
            r#"{"uncommitted_files":0,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"dux"},
               "current_unpushed":{"count":3,"has_remote_refs":true},
               "others":[{"name":"spike","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"dux"}],
               "others_unpushed":{"count":1,"has_remote_refs":true},
               "both_unpushed_error":"git timed out","protected":[]}"#,
            None,
            Some(false),
        );
        assert!(
            planned.question.contains(", keeping its branch agent-x")
                && planned
                    .question
                    .contains(", keeping the other branch it was on: spike"),
            "{}",
            planned.question
        );
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "dux could not count the unpushed commits on agent-x and spike (git timed out); \
                 check them before deleting them."
            )
        );
        let body = planned.body.unwrap();
        assert_eq!(body["branches"]["current"]["unchecked"], "failed");
        assert_eq!(body["branches"]["others"]["unchecked"], "failed");
    }

    /// A flag that asks to delete a branch git could not count is refused
    /// before anything is asked, rather than deleting on an unknown count.
    #[test]
    fn deleting_a_branch_whose_count_failed_is_refused() {
        let current_failed = r#"{"uncommitted_files":0,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"after"},
               "current_unpushed_error":"git timed out","others":[],"protected":[]}"#;
        let refused = try_plan(current_failed, Worktrees::Delete, Some(true), None)
            .err()
            .unwrap();
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "dux could not count the unpushed commits on agent-x (git timed out); check it \
             before deleting it."
        );
        let others_failed = r#"{"uncommitted_files":0,"current_name":"agent-x","current":{"name":"agent-x","oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","origin":"dux"},
               "current_unpushed":{"count":0,"has_remote_refs":true},
               "others":[{"name":"spike","oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","origin":"after"}],
               "others_unpushed_error":"git timed out",
               "both_unpushed":{"count":0,"has_remote_refs":true},"protected":[]}"#;
        let refused = try_plan(others_failed, Worktrees::Delete, Some(false), Some(true))
            .err()
            .unwrap();
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "dux could not count the unpushed commits on spike (git timed out); check it before \
             deleting it."
        );
    }
}

#[cfg(test)]
mod projects_rm_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};

    const PROJECTS: &str = r#"[{"id":"p1","name":"app","path":"/src/app"},{"id":"p2","name":"other","path":"/src/other"}]"#;
    const AGENTS: &str = r#"[
        {"id":"dirty","title":"dirty","provider":"claude","status":"detached","workspace":{"kind":"managed","project_id":"p1","branch_name":"dirty","worktree_path":"/home/me/wt/dirty","worktree_label":"~/wt/dirty"}},
        {"id":"clean","title":"clean","provider":"claude","status":"detached","workspace":{"kind":"managed","project_id":"p1","branch_name":"clean","worktree_path":"/home/me/wt/clean","worktree_label":"~/wt/clean"}},
        {"id":"stuck","title":"stuck","provider":"claude","status":"detached","workspace":{"kind":"managed","project_id":"p1","branch_name":"stuck","worktree_path":"/home/me/wt/stuck","worktree_label":"~/wt/stuck"}},
        {"id":"elsewhere","title":"elsewhere","provider":"claude","status":"detached","workspace":{"kind":"managed","project_id":"p2","branch_name":"elsewhere","worktree_path":"/wt/elsewhere"}},
        {"id":"folder","title":"folder","provider":"claude","status":"detached","workspace":{"kind":"folder","folder_path":"/home/me/f","folder_label":"~/f"}}
    ]"#;

    /// `dux projects rm app` against a dux with three agents in `app`, one in
    /// another project and one standalone, and every path it asked for.
    fn plan(worktrees: Worktrees) -> (Planned, Vec<String>) {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, PROJECTS),
            "/api/v1/sessions" => Reply::json(200, AGENTS),
            "/api/v1/projects/p1/delete-worktrees" => Reply::json(
                200,
                r#"{"removed":["/home/me/wt/dirty","/home/me/wt/clean","/home/me/wt/stuck"],
                    "holding":[],"holding_others":[],"persons":[],"lost_commits":[
                    {"session_id":"dirty","count":2,"has_remote_refs":true,"error":null},
                    {"session_id":"clean","count":0,"has_remote_refs":true,"error":null},
                    {"session_id":"stuck","count":null,"has_remote_refs":null,
                     "error":"another delete is under way in this repository"}]}"#,
            ),
            "/api/v1/sessions/dirty/uncommitted-files"
            | "/api/v1/sessions/elsewhere/uncommitted-files"
            | "/api/v1/sessions/folder/uncommitted-files" => Reply::json(
                200,
                r#"{"uncommitted_files":3,"uncommitted_files_error":null}"#,
            ),
            "/api/v1/sessions/clean/uncommitted-files" => Reply::json(
                200,
                r#"{"uncommitted_files":0,"uncommitted_files_error":null}"#,
            ),
            "/api/v1/sessions/stuck/uncommitted-files" => Reply::json(
                200,
                r#"{"uncommitted_files":null,"uncommitted_files_error":"git timed out"}"#,
            ),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let planned = projects_rm(&client, "app", worktrees, IfAttached::Refuse).unwrap();
        let paths = fake.seen().into_iter().map(|seen| seen.path).collect();
        (planned, paths)
    }

    /// `dux projects rm app --delete-worktrees` against a dux that answers
    /// the delete's plan with `plan`.
    fn planned_against(plan: &'static str) -> Planned {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, PROJECTS),
            "/api/v1/sessions" => Reply::json(200, AGENTS),
            "/api/v1/projects/p1/delete-worktrees" => Reply::json(200, plan),
            path if path.ends_with("/uncommitted-files") => Reply::json(
                200,
                r#"{"uncommitted_files":3,"uncommitted_files_error":null}"#,
            ),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        projects_rm(&client, "app", Worktrees::Delete, IfAttached::Refuse).unwrap()
    }

    /// A worktree dux made that the delete keeps for another worktree inside
    /// it, which only git knows, is named as kept, with why, in the lines
    /// printed before the question, which --yes prints too; its path is
    /// shortened as the screens show it, and its files are not said to go.
    #[test]
    fn the_lines_before_the_question_name_a_worktree_kept_for_another_inside_it() {
        let planned = planned_against(
            r#"{"removed":["/home/me/wt/clean","/home/me/wt/stuck"],"holding":[],
                "holding_others":["/home/me/wt/dirty"],"persons":[],"lost_commits":[]}"#,
        );

        assert_eq!(
            planned.question,
            "Remove project app and delete its agents and the worktrees dux made for them"
        );
        let notice = planned.notice.unwrap_or_default();
        assert!(
            notice.starts_with(
                "The worktrees at ~/wt/clean and ~/wt/stuck are deleted.\n\
                 The worktree at ~/wt/dirty, which holds another worktree, stays.\n"
            ),
            "{notice}"
        );
        assert!(!notice.contains("in dirty"), "{notice}");
    }

    /// A dux that does not report the commits the deleted branches take is
    /// not taken to say none go: the lines say the count is not available
    /// from it.
    #[test]
    fn a_dux_that_does_not_report_lost_commits_is_said_not_to() {
        let planned = planned_against(
            r#"{"removed":["/home/me/wt/clean"],"holding":[],"holding_others":[],"persons":[]}"#,
        );

        let notice = planned.notice.unwrap_or_default();
        assert!(
            notice.ends_with(
                "The count of the commits that go with the agents' branches is not available \
                 from this dux, which does not report it; check the agents' branches before \
                 deleting the project."
            ),
            "{notice}"
        );
    }

    /// A delete that removes no worktree dux made takes no agent's branch,
    /// so a dux that does not report the commits that go is not said to.
    #[test]
    fn a_delete_that_removes_no_worktree_says_nothing_of_the_count() {
        let planned = planned_against(
            r#"{"removed":[],"holding":[],"holding_others":["/home/me/wt/dirty"],"persons":[]}"#,
        );

        let notice = planned.notice.unwrap_or_default();
        assert_eq!(
            notice,
            "The worktree at ~/wt/dirty, which holds another worktree, stays."
        );
    }

    /// Deleting the worktrees says first which of them go, then, one line per
    /// worktree of the project's agents, how many files in it are not
    /// committed, in the delete dialogs' words, or that dux could not look,
    /// and per agent the commits its branches take with them, or why dux
    /// could not count them; a clean worktree, a branch that loses nothing,
    /// another project's agent and a standalone agent say nothing.
    #[test]
    fn deleting_the_worktrees_says_what_goes_with_them() {
        let (planned, asked) = plan(Worktrees::Delete);
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "The worktrees at ~/wt/dirty, ~/wt/clean and ~/wt/stuck are deleted.\n\
                 3 files in dirty aren't committed and will be deleted.\n\
                 dux could not look for uncommitted files in stuck (git timed out); check it \
                 before deleting it.\n\
                 2 commits in dirty are on no branch that stays and on no remote, and will be \
                 deleted.\n\
                 dux could not count the commits in stuck that are on no branch that stays \
                 (another delete is under way in this repository); check its branches before \
                 deleting the project."
            )
        );
        assert!(
            !asked.iter().any(|path| path.contains("elsewhere")
                || path.contains("folder")
                || path.contains("branch-unpushed")),
            "only the project's own worktrees are counted, and no branch is read: {asked:?}"
        );
    }

    /// Worktrees that stay lose nothing, so nothing is counted.
    #[test]
    fn keeping_the_worktrees_counts_nothing() {
        let (planned, asked) = plan(Worktrees::Keep);
        assert!(planned.notice.is_none());
        assert!(
            !asked.iter().any(|path| path.contains("uncommitted-files")),
            "{asked:?}"
        );
    }
}

#[cfg(test)]
mod pull_request_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, Seen, private_dir};
    use crate::wire::{PullRequestMove, PullRequestMoveNamed, PullRequestSort};

    /// A pull request of the shape the sessions read answers with.
    fn pr(number: u64, owner_repo: &str, state: &str, head: Option<&str>, source: &str) -> Value {
        json!({
            "number": number,
            "state": state,
            "title": format!("PR {number}"),
            "url": format!("https://github.com/{owner_repo}/pull/{number}"),
            "host": "github.com",
            "owner_repo": owner_repo,
            "own_repo": owner_repo == "octo/hello",
            "head_branch": head,
            "found": source != "attached",
            "attached": source != "found",
        })
    }

    fn hidden_because(reason: &str, mut pr: Value) -> Value {
        pr["hidden_reason"] = json!(reason);
        pr
    }

    /// Agent `store-tab-rows` in octo/hello, in manual order: #418 found on
    /// its own branch, acme/infra#77 attached, acme/api#77 attached, #415
    /// found on a branch it was on before and attached too; #402 hidden.
    fn agents() -> String {
        let shown = [
            pr(418, "octo/hello", "open", Some("store-tab-rows"), "found"),
            pr(77, "acme/infra", "open", Some("infra-fix"), "attached"),
            pr(77, "acme/api", "draft", None, "attached"),
            pr(415, "octo/hello", "merged", Some("older"), "found+attached"),
        ];
        json!([{
            "id": "a1",
            "title": "store-tab-rows",
            "provider": "claude",
            "status": "active",
            "workspace": {
                "kind": "managed",
                "project_id": "p1",
                "branch_name": "store-tab-rows",
                "worktree_path": "/wt/s",
            },
            "pr_sort": "manual",
            "pr": shown[0],
            "prs": shown,
            "prs_hidden": [
                hidden_because(
                    "by_you",
                    pr(402, "octo/hello", "closed", Some("spike"), "found"),
                ),
                hidden_because(
                    "finished",
                    pr(390, "octo/hello", "merged", Some("spike"), "found"),
                ),
            ],
        }, {
            "id": "a2",
            "title": "notes",
            "provider": "claude",
            "status": "active",
            "workspace": {
                "kind": "folder",
                "folder_path": "/home/me/notes",
                "folder_label": "~/notes",
            },
        }])
        .to_string()
    }

    #[test]
    fn show_lists_the_names_a_running_tab_was_started_without_and_no_values() {
        let mut listed: Vec<Value> = serde_json::from_str(&agents()).unwrap();
        listed[1]["tabs"] = json!([
            {"id": "t1", "provider": "claude", "has_live_process": true,
             "held_back_variables": ["AWS_SECRET_ACCESS_KEY", "OPENAI_API_KEY"]},
            {"id": "t2", "provider": "codex", "has_live_process": true}
        ]);
        let dux = dux_holding(Value::Array(listed).to_string(), |_| Reply::json(404, "{}"));
        let shown = agents_show(&dux.client, "notes").unwrap();
        let line = shown
            .lines()
            .find_map(|line| line.strip_prefix("held_back_variables: "))
            .unwrap_or_else(|| panic!("no held_back_variables in {shown}"));
        assert_eq!(
            serde_json::from_str::<Value>(line).unwrap(),
            json!(["t1: AWS_SECRET_ACCESS_KEY, OPENAI_API_KEY"])
        );
    }

    /// An open tab keeps its number while an older tab of its provider is
    /// closing, and the closing one is numbered by the same rule.
    #[test]
    fn a_tab_keeps_its_number_while_an_older_one_is_closing() {
        let mut listed: Vec<Value> = serde_json::from_str(&agents()).unwrap();
        listed[1]["tabs"] = json!([
            {"id": "t1", "provider": "claude", "has_live_process": true, "created_at_ms": 1},
            {"id": "t3", "provider": "claude", "has_live_process": true, "created_at_ms": 3}
        ]);
        listed[1]["closing_tabs"] = json!([{"id": "t2", "provider": "claude",
            "label": "claude 2", "created_at_ms": 2, "open_tabs_before": 1}]);
        let dux = dux_holding(Value::Array(listed).to_string(), |_| Reply::json(404, "{}"));

        let rows: Vec<Value> =
            serde_json::from_str(&tabs_ls(&dux.client, "notes", Shape::Json).unwrap()).unwrap();
        let labels: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap_or_default(),
                    row["label"].as_str().unwrap_or_default(),
                )
            })
            .collect();

        assert_eq!(
            labels,
            [("t1", "claude"), ("t2", "claude 2"), ("t3", "claude 3")]
        );
        let found = tabs_rm(&dux.client, "notes", "claude 3", IfAttached::Refuse).unwrap();
        assert_eq!(found.path, "/api/v1/sessions/a2/tabs/t3");
    }

    /// A closing tab is listed under the label the server sent for it, not one
    /// the command line works out.
    #[test]
    fn a_closing_tab_is_listed_under_the_label_the_server_sent() {
        let mut listed: Vec<Value> = serde_json::from_str(&agents()).unwrap();
        listed[1]["tabs"] = json!([
            {"id": "t1", "provider": "claude", "has_live_process": true, "created_at_ms": 1}
        ]);
        listed[1]["closing_tabs"] = json!([{"id": "t2", "provider": "claude",
            "label": "claude 7", "created_at_ms": 2, "open_tabs_before": 1}]);
        let dux = dux_holding(Value::Array(listed).to_string(), |_| Reply::json(404, "{}"));

        let rows: Vec<Value> =
            serde_json::from_str(&tabs_ls(&dux.client, "notes", Shape::Json).unwrap()).unwrap();

        assert_eq!(rows[1]["id"], "t2");
        assert_eq!(rows[1]["label"], "claude 7");
    }

    /// A tab and a terminal a person closed whose program has not exited yet
    /// are listed as closing, the tab in its strip place, and removing one is
    /// the retry that force-stops it; no other tab verb finds it.
    #[test]
    fn a_closing_tab_and_terminal_are_listed_as_closing_and_removing_one_force_stops_it() {
        let mut listed: Vec<Value> = serde_json::from_str(&agents()).unwrap();
        listed[1]["tabs"] = json!([
            {"id": "t1", "provider": "claude", "has_live_process": true, "created_at_ms": 1},
            {"id": "t3", "provider": "codex", "has_live_process": false, "created_at_ms": 3}
        ]);
        listed[1]["closing_tabs"] = json!([{"id": "t2", "provider": "claude",
            "label": "claude 2", "created_at_ms": 2, "open_tabs_before": 1}]);
        listed[1]["terminals"] = json!([{"id": "term-1", "label": "Terminal 1",
            "owner": {"kind": "session", "session_id": "a2"}}]);
        listed[1]["closing_terminals"] = json!([{"id": "term-2", "label": "Terminal 2",
            "owner": {"kind": "session", "session_id": "a2"}, "sort_order": 0, "created_at": ""}]);
        let dux = dux_holding(Value::Array(listed).to_string(), |_| Reply::json(404, "{}"));

        let table = tabs_ls(&dux.client, "notes", Shape::Table).unwrap();
        let ids: Vec<&str> = table
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        assert_eq!(ids, ["t1", "t2", "t3"], "{table}");
        let closing = table.lines().find(|line| line.starts_with("t2")).unwrap();
        assert!(
            closing.contains("claude 2") && closing.contains("closing"),
            "{table}"
        );
        let rows: Vec<Value> =
            serde_json::from_str(&tabs_ls(&dux.client, "notes", Shape::Json).unwrap()).unwrap();
        assert_eq!(rows[1]["state"], "closing");
        assert_eq!(rows[1]["running"], false);

        let shown = agents_show(&dux.client, "notes").unwrap();
        assert!(shown.contains("t2 (claude 2, claude, closing)"), "{shown}");
        assert!(shown.contains("term-1 (Terminal 1)"), "{shown}");
        assert!(shown.contains("term-2 (Terminal 2, closing)"), "{shown}");

        let retry = tabs_rm(&dux.client, "notes", "t2", IfAttached::Refuse).unwrap();
        assert_eq!(retry.path, "/api/v1/sessions/a2/tabs/t2?force_stop=true");
        assert!(
            retry.question.starts_with("Force-stop"),
            "{}",
            retry.question
        );
        let polite = tabs_rm(&dux.client, "notes", "t1", IfAttached::Refuse).unwrap();
        assert_eq!(polite.path, "/api/v1/sessions/a2/tabs/t1");
        assert!(
            tabs_stop(&dux.client, "notes", "t2", IfAttached::Refuse).is_err(),
            "a closing tab cannot be stopped"
        );
    }

    const BRANCHES: &str = r#"{"branches":[
          {"name":"store-tab-rows","former_names":["tab-rows","rows"],"current":true,"first_seen_at":"2026-10-02T00:00:00Z","prs":[{"host":"github.com","owner_repo":"octo/hello","number":418}]},
          {"name":"older","former_names":[],"current":false,"first_seen_at":"2026-09-01T00:00:00Z","prs":[{"host":"github.com","owner_repo":"octo/hello","number":415},{"host":"GitHub.com","owner_repo":"Octo/Hello","number":402},{"host":"github.com","owner_repo":"octo/hello","number":399}]}
        ],
        "on_no_listed_branch":[{"host":"github.com","owner_repo":"acme/infra","number":77},{"host":"github.com","owner_repo":"acme/api","number":77}]}"#;

    /// A stand-in dux holding [`agents`], answering what `answer` says for
    /// every other request.
    struct Dux {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    fn dux(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Dux {
        dux_holding(agents(), answer)
    }

    /// [`dux`] holding `sessions` in place of [`agents`].
    fn dux_holding(
        sessions: String,
        answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
    ) -> Dux {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => {
                Reply::json(200, r#"[{"id":"p1","name":"hello","path":"/src/hello"}]"#)
            }
            "/api/v1/sessions" => Reply::json(200, &sessions),
            "/api/v1/sessions/a1/pull-requests/branches" => Reply::json(200, BRANCHES),
            _ => answer(seen),
        });
        let lock_path = dir.path().join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        Dux {
            fake,
            client,
            _lock: lock,
            _dir: dir,
        }
    }

    fn reads() -> Dux {
        dux(|_| Reply::json(404, "{}"))
    }

    #[test]
    fn an_attached_pull_request_names_no_branch_unless_dux_found_it_too() {
        let attached_with_head =
            Pr::deserialize(pr(9, "octo/hello", "open", Some("feature"), "attached")).unwrap();
        assert_eq!(
            attached_with_head.list_line(),
            "#9 open attached https://github.com/octo/hello/pull/9"
        );
        let both = Pr::deserialize(pr(
            9,
            "octo/hello",
            "open",
            Some("feature"),
            "found+attached",
        ))
        .unwrap();
        assert_eq!(
            both.list_line(),
            "#9 open feature https://github.com/octo/hello/pull/9"
        );
    }

    #[test]
    fn show_names_the_shown_pull_request_and_lists_the_shown_and_hidden_ones() {
        let dux = reads();
        let shown = agents_show(&dux.client, "store-tab-rows").unwrap();
        let field = |name: &str| -> Value {
            let line = shown
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{name}: ")))
                .unwrap_or_else(|| panic!("no {name} in {shown}"));
            serde_json::from_str(line).unwrap_or_else(|_| Value::String(line.to_string()))
        };
        assert_eq!(
            field("pull_request"),
            "#418 open https://github.com/octo/hello/pull/418"
        );
        assert_eq!(
            field("pull_requests"),
            json!([
                "#418 open store-tab-rows https://github.com/octo/hello/pull/418",
                "acme/infra#77 open attached https://github.com/acme/infra/pull/77",
                "acme/api#77 draft attached https://github.com/acme/api/pull/77",
                "#415 merged older https://github.com/octo/hello/pull/415",
            ])
        );
        assert_eq!(
            field("pull_requests_hidden"),
            json!([
                "#402 closed spike https://github.com/octo/hello/pull/402",
                "#390 merged spike https://github.com/octo/hello/pull/390 (hidden because it is finished)",
            ])
        );
    }

    #[test]
    fn ls_json_counts_the_shown_pull_requests_and_names_the_first() {
        let dux = reads();
        let listed = agents_ls(&dux.client, None, AgentColumns::All, Shape::Json).unwrap();
        let agents: Value = serde_json::from_str(&listed).unwrap();
        assert_eq!(agents[0]["pull_requests"], 4);
        assert_eq!(
            agents[0]["pull_request"],
            "#418 open https://github.com/octo/hello/pull/418"
        );
    }

    #[test]
    fn a_reference_names_one_pull_request_or_is_refused() {
        let dux = reads();
        let agent = find_agent(&dux.client, "a1").unwrap();
        let url_of = |query: &str| find_pr(&agent, query).map(|pr| pr.url.clone());

        assert_eq!(
            url_of("https://github.com/acme/api/pull/77").unwrap(),
            "https://github.com/acme/api/pull/77"
        );
        assert_eq!(
            url_of("ACME/Infra#77").unwrap(),
            "https://github.com/acme/infra/pull/77"
        );
        assert_eq!(
            url_of("#402").unwrap(),
            "https://github.com/octo/hello/pull/402"
        );
        assert_eq!(
            url_of("418").unwrap(),
            "https://github.com/octo/hello/pull/418"
        );
        for copied in [
            "https://github.com/acme/api/pull/77/files",
            "https://github.com/acme/api/pull/77/",
            "https://github.com/acme/api/pull/77#issuecomment-1",
            "https://GitHub.com/ACME/Api/pull/77",
        ] {
            assert_eq!(
                url_of(copied).unwrap(),
                "https://github.com/acme/api/pull/77",
                "{copied}"
            );
        }
        let elsewhere = url_of("https://ghe.example/acme/api/pull/77#issuecomment-1").unwrap_err();
        assert_eq!(elsewhere.exit, Exit::Failed);
        assert_eq!(
            elsewhere.message,
            "agent store-tab-rows has no pull request \
             https://ghe.example/acme/api/pull/77#issuecomment-1; dux agents prs ls a1 lists them"
        );

        let two = url_of("#77").unwrap_err();
        assert_eq!(two.exit, Exit::Usage);
        assert_eq!(
            two.message,
            "2 pull requests on agent store-tab-rows are #77: https://github.com/acme/infra/pull/77, \
             https://github.com/acme/api/pull/77; name one as owner/repo#77 or by its URL"
        );

        let none = url_of("9").unwrap_err();
        assert_eq!(none.exit, Exit::Failed);
        assert_eq!(
            none.message,
            "agent store-tab-rows has no pull request #9; dux agents prs ls a1 lists them"
        );
    }

    /// The command a refusal points at works whatever the agent's name holds,
    /// as the sort, detach and hide hints' commands do.
    #[test]
    fn a_refusals_command_names_the_agent_by_id() {
        let dux = reads();
        let mut agent = find_agent(&dux.client, "a1").unwrap();
        agent.title = Some("store tab rows".to_string());
        let error = find_pr(&agent, "9").unwrap_err();
        assert_eq!(error.exit, Exit::Failed);
        assert_eq!(
            error.message,
            "agent store tab rows has no pull request #9; dux agents prs ls a1 lists them"
        );
    }

    #[test]
    fn ls_lists_the_order_then_the_hidden_ones_and_says_when_it_is_your_own() {
        let dux = reads();
        let table = prs_ls(&dux.client, "store-tab-rows", Shape::Table).unwrap();
        let lines: Vec<&str> = table.lines().collect();
        assert!(
            lines[0].starts_with("POS") && lines[0].ends_with("TITLE"),
            "{table}"
        );
        let cells: Vec<Vec<&str>> = lines[1..7]
            .iter()
            .map(|line| {
                line.split("   ")
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .collect()
            })
            .collect();
        assert_eq!(
            cells[0][..5],
            ["1", "#418", "open", "store-tab-rows", "found"]
        );
        assert_eq!(cells[1][..4], ["2", "acme/infra#77", "open", "attached"]);
        assert_eq!(
            cells[3][..5],
            ["4", "#415", "merged", "older", "found+attached"]
        );
        assert_eq!(
            cells[4][..5],
            ["hidden", "#402", "closed", "spike", "found"]
        );
        assert_eq!(
            cells[5][..5],
            ["hidden (finished)", "#390", "merged", "spike", "found"]
        );
        assert_eq!(
            lines[7],
            "In your own order (dux agents prs sort a1 auto goes back)."
        );

        let json: Value =
            serde_json::from_str(&prs_ls(&dux.client, "a1", Shape::Json).unwrap()).unwrap();
        assert_eq!(json[0]["position"], 1);
        assert_eq!(json[0]["shown"], true);
        assert_eq!(json[1]["shown"], false);
        assert_eq!(json[4]["position"], Value::Null);
        assert_eq!(json[4]["hidden"], true);
        assert_eq!(json[4]["hidden_reason"], "by_you");
        assert_eq!(json[5]["hidden_reason"], "finished");
        assert_eq!(json[2]["state"], "draft");

        assert_eq!(
            prs_ls(&dux.client, "a1", Shape::Ids).unwrap(),
            "https://github.com/octo/hello/pull/418\nhttps://github.com/acme/infra/pull/77\n\
             https://github.com/acme/api/pull/77\nhttps://github.com/octo/hello/pull/415\n\
             https://github.com/octo/hello/pull/402\nhttps://github.com/octo/hello/pull/390\n"
        );
    }

    #[test]
    fn branches_lists_each_branch_with_its_former_names_then_the_pull_requests_on_none() {
        let dux = reads();
        let table = prs_branches(&dux.client, "a1", Shape::Table).unwrap();
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 4, "{table}");
        assert!(lines[1].starts_with("store-tab-rows   yes"), "{table}");
        assert!(lines[1].contains("tab-rows, rows"), "{table}");
        assert!(
            lines[2].ends_with("#415 merged, #402 closed (hidden), octo/hello#399"),
            "{table}"
        );
        assert!(lines[3].starts_with(' '), "{table}");
        assert!(
            lines[3].ends_with("acme/infra#77 open, acme/api#77 draft"),
            "{table}"
        );
        assert_eq!(
            prs_branches(&dux.client, "a1", Shape::Ids).unwrap(),
            "store-tab-rows\nolder\n"
        );
        let json: Value =
            serde_json::from_str(&prs_branches(&dux.client, "a1", Shape::Json).unwrap()).unwrap();
        assert_eq!(
            json[1]["pull_requests"][2],
            json!({
                "host": "github.com",
                "owner_repo": "octo/hello",
                "number": 399,
                "state": null,
                "hidden": null,
                "url": null,
            })
        );
    }

    #[test]
    fn each_change_plans_its_request_and_its_question() {
        let dux = reads();
        let key = |owner_repo: &str, number: u64| json!({ "host": "github.com", "owner_repo": owner_repo, "number": number });
        let cases: Vec<(Planned, &str, Method, &str, Value)> = vec![
            (
                prs_attach(&dux.client, "a1", "acme/infra#77").unwrap(),
                "Attach pull request acme/infra#77 to agent store-tab-rows",
                Method::Post,
                "/api/v1/sessions/a1/pull-requests",
                json!({ "pr": "acme/infra#77" }),
            ),
            (
                prs_detach(&dux.client, "a1", "acme/infra#77").unwrap(),
                "Detach pull request #77 (acme/infra) from agent store-tab-rows",
                Method::Post,
                "/api/v1/sessions/a1/pull-requests/detach",
                key("acme/infra", 77),
            ),
            (
                prs_hide(&dux.client, "a1", "#418").unwrap(),
                "Hide pull request #418 on agent store-tab-rows",
                Method::Post,
                "/api/v1/sessions/a1/pull-requests/hide",
                key("octo/hello", 418),
            ),
            (
                prs_unhide(&dux.client, "a1", "402").unwrap(),
                "Show pull request #402 again on agent store-tab-rows",
                Method::Post,
                "/api/v1/sessions/a1/pull-requests/show",
                key("octo/hello", 402),
            ),
            (
                prs_sort(&dux.client, "a1", PullRequestSort::Automatic).unwrap(),
                "Put agent store-tab-rows's pull requests in automatic order",
                Method::Put,
                "/api/v1/sessions/a1/pull-requests/sort",
                json!({ "mode": "automatic" }),
            ),
            (
                prs_sort(&dux.client, "a1", PullRequestSort::Manual).unwrap(),
                "Put agent store-tab-rows's pull requests in your own order",
                Method::Put,
                "/api/v1/sessions/a1/pull-requests/sort",
                json!({ "mode": "manual" }),
            ),
            (
                prs_move(
                    &dux.client,
                    "a1",
                    "#415",
                    PullRequestMove::Named(PullRequestMoveNamed::Top),
                )
                .unwrap(),
                "Move pull request #415 to the top on agent store-tab-rows",
                Method::Post,
                "/api/v1/sessions/a1/pull-requests/move",
                json!({ "pr": key("octo/hello", 415), "to": "top" }),
            ),
            (
                prs_move(&dux.client, "a1", "#415", PullRequestMove::Position(2)).unwrap(),
                "Move pull request #415 to position 2 on agent store-tab-rows",
                Method::Post,
                "/api/v1/sessions/a1/pull-requests/move",
                json!({ "pr": key("octo/hello", 415), "to": 2 }),
            ),
        ];
        for (planned, question, method, path, body) in cases {
            assert_eq!(planned.question, question);
            assert_eq!((planned.method, planned.path.as_str()), (method, path));
            assert_eq!(planned.body, Some(body), "{question}");
        }
    }

    #[test]
    fn a_change_that_cannot_apply_is_refused_before_anything_is_asked() {
        let dux = reads();
        let detach = prs_detach(&dux.client, "a1", "#418").unwrap_err();
        assert_eq!(detach.exit, Exit::Usage);
        assert_eq!(
            detach.message,
            "#418 on store-tab-rows was found by dux, not attached; hide it instead (dux agents \
             prs hide a1 https://github.com/octo/hello/pull/418)"
        );
        let hide = prs_hide(&dux.client, "a1", "acme/api#77").unwrap_err();
        assert_eq!(hide.exit, Exit::Usage);
        assert_eq!(
            hide.message,
            "acme/api#77 on store-tab-rows was attached, not found by dux; detach it instead (dux \
             agents prs detach a1 https://github.com/acme/api/pull/77)"
        );
        let ambiguous = prs_hide(&dux.client, "a1", "77").unwrap_err();
        assert_eq!(ambiguous.exit, Exit::Usage);

        let hidden = prs_move(
            &dux.client,
            "a1",
            "#402",
            PullRequestMove::Named(PullRequestMoveNamed::Top),
        )
        .unwrap_err();
        assert_eq!(hidden.exit, Exit::Usage);
        assert_eq!(
            hidden.message,
            "#402 is hidden on \"store-tab-rows\"; show it again before moving it."
        );
        for position in [0, 5] {
            let beyond = prs_move(
                &dux.client,
                "a1",
                "#418",
                PullRequestMove::Position(position),
            )
            .unwrap_err();
            assert_eq!(beyond.exit, Exit::Usage);
            assert_eq!(
                beyond.message,
                "\"store-tab-rows\" shows 4 pull requests; a position is 1 to 4."
            );
        }

        let branches_refusal = prs_branches(&dux.client, "a2", Shape::Json).unwrap_err();
        assert_eq!(branches_refusal.exit, Exit::Usage);
        assert_eq!(
            branches_refusal.message,
            "Agent \"notes\" is a standalone agent: it runs in a folder you chose and has no \
             branch of its own, so there is nothing to list branches for. Add its folder as a \
             project if you want dux to manage branches and worktrees for it."
        );
        let bare_refusal = prs_attach(&dux.client, "a2", "#1").unwrap_err();
        assert_eq!(bare_refusal.exit, Exit::Usage);
        assert_eq!(
            bare_refusal.message,
            crate::engine::pull_requests::standalone_bare_pr_number_refusal("notes", 1).plain()
        );
        assert!(dux.fake.seen().iter().all(|seen| seen.method == "GET"));
    }

    #[test]
    fn an_attach_and_a_move_report_the_final_their_operation_ended_with() {
        const ATTACHED: &str = "Attached acme/infra#77 to store-tab-rows. It has 5 pull \
                                requests now; the banner shows #418 because open ones come first.";
        const MOVED: &str = "Moved #415 to position 2 on store-tab-rows and switched to your own \
                             order; choose Automatic under Sort to go back.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("POST", "/api/v1/sessions/a1/pull-requests?operation=1") => Reply::json(
                202,
                r#"{"id":"op-1","kind":"pr.attach","state":"running","message":"","created":[],"removed":[],"parts":[]}"#,
            ),
            ("GET", path) if path.starts_with("/api/v1/operations/op-1") => Reply::json(
                200,
                &format!(
                    r#"{{"id":"op-1","kind":"pr.attach","state":"succeeded","message":"{ATTACHED}","created":[],"removed":[],"parts":[]}}"#
                ),
            ),
            ("POST", "/api/v1/sessions/a1/pull-requests/move?operation=1") => Reply::json(
                202,
                &format!(
                    r#"{{"id":"op-2","kind":"pr.move","state":"succeeded","message":"{MOVED}","created":[],"removed":[],"parts":[]}}"#
                ),
            ),
            _ => Reply::json(404, "{}"),
        });
        let attach = prs_attach(&dux.client, "a1", "acme/infra#77").unwrap();
        assert_eq!(
            perform(&dux.client, &attach, Some(Duration::from_secs(5))).unwrap(),
            format!("{ATTACHED}\n")
        );
        let moved = prs_move(&dux.client, "a1", "#415", PullRequestMove::Position(2)).unwrap();
        assert_eq!(
            perform(&dux.client, &moved, Some(Duration::from_secs(5))).unwrap(),
            format!("{MOVED}\n")
        );
    }

    /// One the setting hides because it is finished is asked about rather
    /// than refused here, so the engine's own reason, which dux refuses the
    /// change with, is what the command prints, and it ends as failed.
    #[test]
    fn moving_or_showing_one_hidden_because_it_is_finished_fails_with_the_engines_reason() {
        const FINISHED: &str = "#390 on \"store-tab-rows\" is hidden because it is finished and \
                                an open or draft one is showing; turn off the setting that hides \
                                finished pull requests to move it.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            (
                "POST",
                "/api/v1/sessions/a1/pull-requests/move?operation=1"
                | "/api/v1/sessions/a1/pull-requests/show?operation=1",
            ) => Reply::with_headers(
                422,
                &[(crate::answer::REASON_HEADER, "refused".to_string())],
                &json!({ "error": "refused", "message": FINISHED }).to_string(),
            ),
            _ => Reply::json(404, "{}"),
        });
        let moved = prs_move(
            &dux.client,
            "a1",
            "#390",
            PullRequestMove::Named(PullRequestMoveNamed::Top),
        )
        .expect("asked, not refused here");
        let unhidden = prs_unhide(&dux.client, "a1", "#390").expect("asked, not refused here");
        for planned in [moved, unhidden] {
            let failed = perform(&dux.client, &planned, Some(Duration::from_secs(5))).unwrap_err();
            assert_eq!(failed.exit, Exit::Failed, "{}", failed.message);
            assert!(failed.message.contains(FINISHED), "{}", failed.message);
        }
    }

    #[test]
    fn standalone_agent_prs_work_except_branches_and_bare_number_attach() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let attached = pr(77, "acme/infra", "open", None, "attached");
        let second = pr(88, "acme/api", "draft", None, "attached");
        let sessions = json!([{
            "id": "sa1",
            "title": "notes",
            "provider": "claude",
            "status": "active",
            "workspace": {
                "kind": "folder",
                "folder_path": "/home/me/notes",
                "folder_label": "~/notes",
                "created_by_dux": false,
            },
            "pr_sort": "automatic",
            "pr": attached,
            "prs": [attached, second],
            "prs_hidden": [],
        }])
        .to_string();
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, "[]"),
            "/api/v1/sessions" => Reply::json(200, &sessions),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();

        // Listing works on standalone agent and shows attached PRs.
        let table = prs_ls(&client, "sa1", Shape::Table).expect("prs_ls works on standalone");
        assert!(table.contains("acme/infra#77"), "{table}");
        assert!(table.contains("acme/api#88"), "{table}");

        // Attach accepts link and owner/repo#number.
        let by_url = prs_attach(&client, "sa1", "https://github.com/acme/repo/pull/99")
            .expect("attach by URL");
        assert_eq!(by_url.path, "/api/v1/sessions/sa1/pull-requests");
        let by_repo = prs_attach(&client, "sa1", "acme/repo#99").expect("attach by owner/repo#num");
        assert_eq!(by_repo.path, "/api/v1/sessions/sa1/pull-requests");

        // Bare number is refused before asking with the exact shared sentence.
        for bare in ["123", "#123"] {
            let err = prs_attach(&client, "sa1", bare).unwrap_err();
            assert_eq!(err.exit, Exit::Usage);
            assert_eq!(
                err.message,
                crate::engine::pull_requests::standalone_bare_pr_number_refusal("notes", 123)
                    .plain()
            );
        }

        // Detach, sort, move all plan cleanly on standalone.
        assert_eq!(
            prs_detach(&client, "sa1", "acme/infra#77").unwrap().path,
            "/api/v1/sessions/sa1/pull-requests/detach"
        );
        assert_eq!(
            prs_sort(&client, "sa1", PullRequestSort::Manual)
                .unwrap()
                .path,
            "/api/v1/sessions/sa1/pull-requests/sort"
        );
        assert_eq!(
            prs_move(
                &client,
                "sa1",
                "acme/api#88",
                PullRequestMove::Named(PullRequestMoveNamed::Top)
            )
            .unwrap()
            .path,
            "/api/v1/sessions/sa1/pull-requests/move"
        );

        // Branches still refuses standalone.
        let err = prs_branches(&client, "sa1", Shape::Table).unwrap_err();
        assert_eq!(err.exit, Exit::Usage);
        assert!(err.message.contains("standalone agent"), "{}", err.message);
        assert!(
            err.message.contains("a folder you chose"),
            "{}",
            err.message
        );
    }

    #[test]
    fn standalone_branch_feature_refusals_name_who_created_the_folder() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let sessions = json!([
            {
                "id": "made",
                "title": "made-agent",
                "provider": "claude",
                "status": "active",
                "workspace": {
                    "kind": "folder",
                    "folder_path": "/home/me/.config/dux/agents/made-agent",
                    "folder_label": "~/.config/dux/agents/made-agent",
                    "created_by_dux": true,
                },
            },
            {
                "id": "chosen",
                "title": "chosen-agent",
                "provider": "claude",
                "status": "active",
                "workspace": {
                    "kind": "folder",
                    "folder_path": "/home/me/notes",
                    "folder_label": "~/notes",
                    "created_by_dux": false,
                },
            }
        ])
        .to_string();
        let _fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, "[]"),
            "/api/v1/sessions" => Reply::json(200, &sessions),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();

        for (id, expected_folder) in [
            ("made", "a folder dux created"),
            ("chosen", "a folder you chose"),
        ] {
            let refusals = [
                (
                    "recreate",
                    agents_recreate(&client, id, RestartTabs::Leave, IfAttached::Refuse)
                        .map(|_| ()),
                ),
                (
                    "startup_rerun",
                    agents_startup_rerun(&client, id, IfAttached::Refuse).map(|_| ()),
                ),
                (
                    "startup_logs",
                    agents_startup_logs(&client, id, LogPick::Newest).map(|_| ()),
                ),
                (
                    "rename_branch",
                    agents_rename(
                        &client,
                        id,
                        "next",
                        crate::engine::BranchRename::AlsoTheBranch,
                        IfAttached::Refuse,
                    )
                    .map(|_| ()),
                ),
                (
                    "prs_branches",
                    prs_branches(&client, id, Shape::Table).map(|_| ()),
                ),
            ];
            for (what, result) in refusals {
                let err = result.unwrap_err();
                assert_eq!(err.exit, Exit::Usage, "{id} {what}");
                assert!(
                    err.message.contains(expected_folder),
                    "{id} {what}: expected {expected_folder:?} in {:?}",
                    err.message
                );
            }
        }
    }
}

#[cfg(test)]
mod terminal_row_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};

    /// A project row of two tabs, a standalone row of one, and an agent's own
    /// terminal, as the server lists them.
    const TERMINALS: &str = r#"[
        {"id":"term-1","owner":{"kind":"project","project_id":"p1"},"label":"Terminal 1",
         "sort_order":1,"row":{"id":"trow-1","tab_index":0,"tab_count":2}},
        {"id":"term-2","owner":{"kind":"project","project_id":"p1"},"label":"Terminal 2",
         "sort_order":1,"row":{"id":"trow-1","tab_index":1,"tab_count":2}},
        {"id":"term-3","owner":{"kind":"standalone","cwd_label":"~"},"label":"Shell",
         "sort_order":2,"row":{"id":"trow-2","tab_index":0,"tab_count":1}},
        {"id":"term-4","owner":{"kind":"session","session_id":"s1"},"label":"Docked",
         "sort_order":4}
    ]"#;

    /// A tab of the standalone row a person closed whose shell has not exited
    /// yet, and a row of which every tab is closing, as the server lists them.
    const CLOSING: &str = r#"[
        {"id":"term-5","owner":{"kind":"standalone","cwd_label":"~"},"label":"Old shell",
         "sort_order":2,"created_at":"","row":{"id":"trow-2","open_tabs_before":1}},
        {"id":"term-6","owner":{"kind":"project","project_id":"p1"},"label":"Stuck",
         "sort_order":3,"created_at":"","row":{"id":"trow-3","open_tabs_before":0,
         "list_row":{"name":"Kept","created_at":"","updated_at":""}}}
    ]"#;

    fn dux_running(dir: &Path) -> (FakeDux, crate::lockfile::SingleInstanceLock, Client) {
        let socket = dir.join("dux.sock");
        let fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => {
                Reply::json(200, r#"[{"id":"p1","name":"app","path":"/src/app"}]"#)
            }
            "/api/v1/sessions" => Reply::json(200, "[]"),
            "/api/v1/terminals" => Reply::json(200, TERMINALS),
            "/api/v1/closing-terminals" => Reply::json(200, CLOSING),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        (fake, lock, client)
    }

    #[test]
    fn the_listing_shows_each_terminals_row_and_place_in_it() {
        let dir = private_dir();
        let (_fake, _lock, client) = dux_running(dir.path());

        let table = terminals_ls(&client, Shape::Table).unwrap();
        let line = |id: &str| {
            table
                .lines()
                .find(|line| line.starts_with(id))
                .unwrap_or_else(|| panic!("{id} is listed: {table}"))
                .to_string()
        };
        assert!(table.lines().next().unwrap().contains("ROW"), "{table}");
        assert!(line("term-1").contains("trow-1") && line("term-1").contains("1/2"));
        assert!(line("term-2").contains("trow-1") && line("term-2").contains("2/2"));
        // Its row also draws the closing term-5.
        assert!(line("term-3").contains("trow-2") && line("term-3").contains("1/2"));
        assert!(!line("term-4").contains("trow"), "{table}");

        let listed: Value = serde_json::from_str(&terminals_ls(&client, Shape::Json).unwrap())
            .expect("a JSON listing");
        assert_eq!(listed[1]["row"], "trow-1");
        assert_eq!(listed[1]["tab"], 2);
        assert_eq!(listed[1]["tabs"], 2);
        let docked = listed
            .as_array()
            .and_then(|all| all.iter().find(|terminal| terminal["id"] == "term-4"))
            .expect("the agent's terminal");
        assert_eq!(docked["row"], Value::Null);
    }

    #[test]
    fn a_closing_terminal_is_listed_as_closing_in_its_row() {
        let dir = private_dir();
        let (_fake, _lock, client) = dux_running(dir.path());

        let table = terminals_ls(&client, Shape::Table).unwrap();
        let line = |id: &str| {
            table
                .lines()
                .find(|line| line.starts_with(id))
                .unwrap_or_else(|| panic!("{id} is listed: {table}"))
                .to_string()
        };
        assert!(table.lines().next().unwrap().contains("STATE"), "{table}");
        assert!(line("term-1").contains("open"), "{table}");
        assert!(line("term-5").contains("closing"), "{table}");
        assert!(line("term-5").contains("trow-2"), "{table}");
        assert!(line("term-6").contains("closing"), "{table}");
        let order: Vec<&str> = table
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        assert_eq!(
            order,
            ["term-1", "term-2", "term-3", "term-5", "term-6", "term-4"],
            "each closing terminal in its row's place: {table}"
        );
        assert!(line("term-3").contains("1/2"), "{table}");
        assert!(line("term-5").contains("2/2"), "{table}");
        assert!(line("term-6").contains("1/1"), "{table}");

        let listed: Vec<Value> =
            serde_json::from_str(&terminals_ls(&client, Shape::Json).unwrap()).unwrap();
        let state = |id: &str| {
            listed
                .iter()
                .find(|terminal| terminal["id"] == id)
                .unwrap_or_else(|| panic!("{id} is listed"))["state"]
                .clone()
        };
        assert_eq!(state("term-2"), "open");
        assert_eq!(state("term-5"), "closing");
        let place = |id: &str| {
            let terminal = listed
                .iter()
                .find(|terminal| terminal["id"] == id)
                .unwrap_or_else(|| panic!("{id} is listed"));
            (terminal["tab"].clone(), terminal["tabs"].clone())
        };
        assert_eq!(place("term-5"), (json!(2), json!(2)));
    }

    #[test]
    fn removing_a_closing_terminal_or_a_row_with_one_force_stops_it() {
        let dir = private_dir();
        let (_fake, _lock, client) = dux_running(dir.path());

        let one = terminals_rm(
            &client,
            "Old shell",
            TerminalsRm::Terminal,
            IfAttached::Refuse,
        )
        .unwrap();
        assert_eq!(one.path, "/api/v1/terminals/term-5?force_stop=true");
        assert!(
            one.question.starts_with("Force-stop Old shell ("),
            "{}",
            one.question
        );
        let project = terminals_rm(
            &client,
            "term-6",
            TerminalsRm::Terminal,
            IfAttached::GoAhead,
        )
        .unwrap();
        assert_eq!(
            project.path,
            "/api/v1/projects/p1/terminals/term-6?force_stop=true&force_connected=true"
        );

        let mixed = terminals_rm(&client, "trow-2", TerminalsRm::Row, IfAttached::Refuse).unwrap();
        assert_eq!(mixed.path, "/api/v1/terminal-rows/trow-2?force_stop=true");
        assert!(
            mixed.question.contains("Shell") && mixed.question.contains("Old shell"),
            "the question names what it closes and what it force-stops: {}",
            mixed.question
        );
        let closing = terminals_rm(&client, "Stuck", TerminalsRm::Row, IfAttached::Refuse).unwrap();
        assert_eq!(closing.path, "/api/v1/terminal-rows/trow-3?force_stop=true");
        assert!(
            closing
                .question
                .starts_with("Force-stop every tab of Kept (")
                && closing.question.ends_with("), already closing: Stuck"),
            "a closing row goes by the name it had: {}",
            closing.question
        );
        let open = terminals_rm(&client, "trow-1", TerminalsRm::Row, IfAttached::Refuse).unwrap();
        assert_eq!(open.path, "/api/v1/terminal-rows/trow-1");
    }

    #[test]
    fn a_tab_is_added_to_the_row_any_of_its_terminals_or_its_id_names() {
        let dir = private_dir();
        let (_fake, _lock, client) = dux_running(dir.path());

        for query in ["trow-1", "term-2", "Terminal 2"] {
            let planned = terminals_add(
                &client,
                TerminalFor::Row(query.to_string()),
                IfAttached::Refuse,
            )
            .unwrap();
            assert_eq!(
                planned.path, "/api/v1/terminal-rows/trow-1/terminals",
                "{query}"
            );
            assert!(
                planned
                    .question
                    .starts_with("Open a terminal as a new tab of Terminal 1 ("),
                "{}",
                planned.question
            );
        }
        let refused = terminals_add(
            &client,
            TerminalFor::Row("term-4".to_string()),
            IfAttached::Refuse,
        )
        .expect_err("an agent's terminal is in no row");
        assert!(
            refused.message.starts_with("Docked belongs to an agent"),
            "{}",
            refused.message
        );
    }

    #[test]
    fn a_whole_row_closes_only_when_asked_and_names_every_tab() {
        let dir = private_dir();
        let (_fake, _lock, client) = dux_running(dir.path());

        let one =
            terminals_rm(&client, "term-2", TerminalsRm::Terminal, IfAttached::Refuse).unwrap();
        assert_eq!(one.path, "/api/v1/projects/p1/terminals/term-2");
        assert!(
            one.question.starts_with("Close Terminal 2 ("),
            "the question leads with the terminal's name: {}",
            one.question
        );

        let row = terminals_rm(&client, "term-2", TerminalsRm::Row, IfAttached::GoAhead).unwrap();
        assert_eq!(
            row.path,
            "/api/v1/terminal-rows/trow-1?force_connected=true"
        );
        assert!(
            row.question.starts_with("Close every tab of Terminal 1 (")
                && row.question.ends_with("): Terminal 1, Terminal 2"),
            "the question names every tab it closes: {}",
            row.question
        );
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{FakeDux, Reply, Seen, private_dir};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const BUILD: &str = r#"{"version":"v1","process":"p","api":1}"#;
    const RECORD: &str = r#"{"id":"op-1","kind":"sidebar.move","state":"succeeded","message":"","created":[],"removed":[],"parts":[]}"#;

    struct Dux {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    fn agent(id: &str, title: &str, slot: &str, tabs: &[&str]) -> String {
        agent_with_status(id, title, slot, tabs, "active")
    }

    fn agent_with_status(id: &str, title: &str, slot: &str, tabs: &[&str], status: &str) -> String {
        let tabs: Vec<Value> = tabs
            .iter()
            .map(|tab| json!({ "id": tab, "provider": "claude", "created_at_ms": 0 }))
            .collect();
        json!({
            "id": id,
            "title": title,
            "provider": "claude",
            "workspace": {
                "kind": "managed",
                "project_id": "p1",
                "branch_name": title,
                "worktree_path": format!("/wt/{id}"),
            },
            "status": status,
            "working": false,
            "needs_attention": false,
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "slot_tab_id": slot,
            "tabs": tabs,
        })
        .to_string()
    }

    fn removing_agent(id: &str, title: &str) -> String {
        let mut value: Value = serde_json::from_str(&agent(
            id,
            title,
            &format!("{id}-slot"),
            &[&format!("{id}-slot")],
        ))
        .expect("an agent");
        value["removing"] = json!(true);
        value.to_string()
    }

    fn owner(kind: &str) -> Value {
        match kind {
            "session" => json!({ "kind": "session", "session_id": "a1" }),
            "project" => json!({ "kind": "project", "project_id": "p1" }),
            _ => json!({ "kind": "standalone", "cwd_label": "~/x" }),
        }
    }

    fn terminal(
        id: &str,
        kind: &str,
        label: &str,
        row: Option<(&str, usize)>,
        list_after: Option<&str>,
    ) -> String {
        let mut value = json!({
            "id": id,
            "owner": owner(kind),
            "label": label,
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "working": false,
            "typing": false,
            "list_after": list_after,
        });
        if let Some((row_id, tab_index)) = row {
            value["row"] = json!({
                "id": row_id,
                "tab_index": tab_index,
                "tab_count": 1,
            });
        }
        value.to_string()
    }

    /// A stand-in dux holding the successive `/sessions` answers, one
    /// `/terminals` answer and one sort mode; anything else is `answer`.
    fn dux(
        sessions: Vec<String>,
        terminals: &[String],
        sort: &str,
        answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
    ) -> Dux {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let bootstrap = format!(r#"{{"agent_sort":"{sort}"}}"#);
        let terminals_body = format!("[{}]", terminals.join(","));
        let reads = Arc::new(AtomicUsize::new(0));
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/bootstrap" => Reply::json(200, &bootstrap),
            "/api/v1/sessions" => {
                let read = reads.fetch_add(1, Ordering::SeqCst);
                let body = sessions
                    .get(read.min(sessions.len().saturating_sub(1)))
                    .map_or("[]", String::as_str);
                Reply::json(200, body)
            }
            "/api/v1/terminals" => Reply::json(200, &terminals_body),
            _ => answer(seen),
        });
        let lock_path = dir.path().join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        Dux {
            fake,
            client,
            _lock: lock,
            _dir: dir,
        }
    }

    fn posts(dux: &Dux) -> Vec<Seen> {
        dux.fake
            .seen()
            .into_iter()
            .filter(|seen| seen.method == "POST")
            .collect()
    }

    fn body(seen: &Seen) -> Value {
        serde_json::from_str(&seen.body).expect("a JSON body")
    }

    /// A dux whose every change is taken and already finished.
    fn dux_that_takes(sessions: Vec<String>, terminals: &[String], sort: &str) -> Dux {
        dux(sessions, terminals, sort, |_| Reply::json(202, RECORD))
    }

    fn at(position: usize) -> MoveTo {
        MoveTo::Position(std::num::NonZeroUsize::new(position).expect("a position from 1"))
    }

    fn apply(dux: &Dux, planned: &Planned) -> Result<String, CliError> {
        if let Some(message) = planned.nothing_message() {
            return Ok(message.to_string());
        }
        perform(&dux.client, planned, Some(Duration::from_secs(2)))
    }

    fn two_agents() -> Vec<String> {
        vec![
            agent("a1", "alpha", "a1-slot", &["a1-slot"]),
            agent("a2", "zeta", "a2-slot", &["a2-slot"]),
        ]
    }

    /// One `/sessions` answer holding `agents`.
    fn sessions(agents: &[String]) -> String {
        format!("[{}]", agents.join(","))
    }

    #[test]
    fn a_move_counts_the_inactive_tail_where_the_sidebar_shows_it() {
        let stored = vec![
            agent("a1", "alpha", "a1-slot", &["a1-slot"]),
            agent_with_status("ai", "idle", "ai-slot", &["ai-slot"], "exited"),
            agent("a2", "beta", "a2-slot", &["a2-slot"]),
        ];
        let dux = dux_that_takes(vec![sessions(&stored)], &[], "manual");
        let planned = agents_move(&dux.client, "beta", MoveTo::Up).unwrap();
        let moved = apply(&dux, &planned).unwrap();
        assert_eq!(
            moved,
            "Moved agent beta to position 1 of 3 in the sidebar. The sidebar is now in your own manual order.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].path.starts_with("/api/v1/sidebar/order"));
        let body = body(&posts[0]);
        assert_eq!(
            body["session_ids"],
            json!(["a2", "a1", "ai"]),
            "the stored order puts the row where the shown list has it"
        );
        assert_eq!(body["sort"], "manual");
    }

    #[test]
    fn a_move_reorders_the_agents_and_switches_the_sort_in_one_request() {
        let dux = dux_that_takes(vec![sessions(&two_agents())], &[], "name");
        let planned = agents_move(&dux.client, "alpha", MoveTo::Down).unwrap();
        let moved = apply(&dux, &planned).unwrap();
        assert_eq!(
            moved,
            "Moved agent alpha to position 2 of 2 in the sidebar. The sidebar is now in your own manual order.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "one atomic request: {posts:?}");
        assert!(posts[0].path.starts_with("/api/v1/sidebar/order"));
        let body = body(&posts[0]);
        assert_eq!(body["expected_session_ids"], json!(["a1", "a2"]));
        assert_eq!(body["session_ids"], json!(["a2", "a1"]));
        assert_eq!(body["expected_sort"], "name");
        assert_eq!(body["sort"], "manual");
    }

    #[test]
    fn a_move_that_changes_nothing_says_so_and_sends_nothing() {
        let dux = dux_that_takes(vec![sessions(&two_agents())], &[], "name");
        let planned = agents_move(&dux.client, "alpha", MoveTo::Up).unwrap();
        assert_eq!(
            apply(&dux, &planned).unwrap(),
            "Agent alpha is already at the top of the sidebar, so nothing moved.\n"
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));
    }

    /// alpha and beta are running and idle is not, so the hand-placed order
    /// shows alpha, beta, idle whatever order they are stored in.
    fn running_around_an_idle_agent() -> Dux {
        let stored = vec![
            agent("a1", "alpha", "a1-slot", &["a1-slot"]),
            agent_with_status("ai", "idle", "ai-slot", &["ai-slot"], "exited"),
            agent("a2", "beta", "a2-slot", &["a2-slot"]),
        ];
        dux_that_takes(vec![sessions(&stored)], &[], "manual")
    }

    #[test]
    fn under_the_activity_sort_a_failure_nobody_has_looked_at_counts_from_the_top() {
        let mut failed: Value =
            serde_json::from_str(&agent("a2", "beta", "a2-slot", &["a2-slot"])).unwrap();
        failed["turn_failed"] = json!(true);
        failed["turn_failed_unseen"] = json!(true);
        let stored = vec![
            agent("a1", "alpha", "a1-slot", &["a1-slot"]),
            failed.to_string(),
        ];
        let dux = dux_that_takes(vec![sessions(&stored)], &[], "active");
        let planned = agents_move(&dux.client, "beta", MoveTo::Top).unwrap();
        assert_eq!(
            planned.nothing_message(),
            Some("Agent beta is already at the top of the sidebar, so nothing moved.\n")
        );
    }

    #[test]
    fn a_stopped_agent_with_a_terminal_keeps_its_place_among_the_running_rows() {
        let mut idle: Value = serde_json::from_str(&agent_with_status(
            "ai",
            "idle",
            "ai-slot",
            &["ai-slot"],
            "exited",
        ))
        .unwrap();
        idle["terminals"] = json!([{
            "id": "t9",
            "owner": { "kind": "session", "session_id": "ai" },
            "label": "Docked",
        }]);
        let stored = vec![
            agent("a1", "alpha", "a1-slot", &["a1-slot"]),
            idle.to_string(),
            agent("a2", "beta", "a2-slot", &["a2-slot"]),
        ];
        let dux = dux_that_takes(vec![sessions(&stored)], &[], "manual");
        let planned = agents_move(&dux.client, "alpha", MoveTo::Bottom).unwrap();
        assert_eq!(
            apply(&dux, &planned).unwrap(),
            "Moved agent alpha to position 3 of 3 in the sidebar. The sidebar is now in your own manual order.\n"
        );
        let posts = posts(&dux);
        assert_eq!(body(&posts[0])["session_ids"], json!(["ai", "a2", "a1"]));
    }

    #[test]
    fn bottom_takes_a_running_agent_to_the_end_of_the_running_rows() {
        let dux = running_around_an_idle_agent();
        let planned = agents_move(&dux.client, "alpha", MoveTo::Bottom).unwrap();
        assert_eq!(
            apply(&dux, &planned).unwrap(),
            "Moved agent alpha to position 2 of 3 in the sidebar. The sidebar is now in your own manual order.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(body(&posts[0])["session_ids"], json!(["a2", "a1", "ai"]));
    }

    #[test]
    fn a_row_already_as_far_as_it_can_go_says_where_it_stays() {
        let dux = running_around_an_idle_agent();
        let planned = agents_move(&dux.client, "beta", MoveTo::Down).unwrap();
        assert_eq!(
            planned.nothing_message(),
            Some(
                "Agent beta stays at position 2 of 3 in the sidebar, the lowest place the sidebar can show it, so nothing moved.\n"
            )
        );
        let planned = agents_move(&dux.client, "idle", MoveTo::Top).unwrap();
        assert_eq!(
            planned.nothing_message(),
            Some(
                "Agent idle stays at position 3 of 3 in the sidebar, the highest place the sidebar can show it, so nothing moved.\n"
            )
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));
    }

    #[test]
    fn a_position_the_sidebar_cannot_show_the_row_at_is_refused_with_the_ones_it_can() {
        let dux = running_around_an_idle_agent();
        let refused = agents_move(&dux.client, "alpha", at(3)).unwrap_err();
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "The sidebar cannot show agent alpha at position 3 of 3. It can show it at positions 1 to 2."
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));
    }

    #[test]
    fn a_position_past_the_last_row_is_refused_before_anything_is_sent() {
        let dux = dux_that_takes(vec![sessions(&two_agents())], &[], "manual");
        let refused = agents_move(&dux.client, "alpha", at(9)).unwrap_err();
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "The sidebar shows 2 rows, so position 9 is past the end. Use a position from 1 to 2."
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));
    }

    #[test]
    fn a_terminal_row_moves_by_its_anchor_among_the_agents() {
        let dux = dux_that_takes(
            vec![sessions(&two_agents())],
            &[terminal(
                "t1",
                "project",
                "Terminal 1",
                Some(("trow-1", 0)),
                None,
            )],
            "manual",
        );
        let planned = terminals_move(&dux.client, "t1", MoveTo::Down).unwrap();
        let moved = apply(&dux, &planned).unwrap();
        assert_eq!(
            moved,
            "Moved Terminal 1 to position 2 of 3 in the sidebar. The sidebar is now in your own manual order.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].path.starts_with("/api/v1/sidebar/order"));
        assert_eq!(
            body(&posts[0])["placements"],
            json!([{ "terminal_id": "t1", "after_agent": "a1" }])
        );
    }

    #[test]
    fn the_positions_a_row_can_take_read_as_runs() {
        assert_eq!(positions_named(&[2]), "position 2");
        assert_eq!(positions_named(&[1, 2, 3, 5]), "positions 1 to 3 or 5");
        assert_eq!(positions_named(&[1, 3, 5, 6]), "positions 1, 3 or 5 to 6");
    }

    #[test]
    fn an_agents_own_terminal_says_it_has_no_row_of_its_own() {
        let dux = dux_that_takes(
            vec![sessions(&two_agents())],
            &[terminal("t1", "session", "Terminal 1", None, None)],
            "manual",
        );
        let refused = terminals_move(&dux.client, "t1", MoveTo::Top).unwrap_err();
        assert_eq!(refused.exit, Exit::Usage);
        assert!(
            refused.message.starts_with("Terminal 1 belongs to an agent")
                && refused.message.contains("docks under the agent"),
            "{}",
            refused.message
        );
        assert!(
            !refused.message.contains("dux agents tabs move"),
            "the command cannot move a docked terminal: {}",
            refused.message
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));
    }

    #[test]
    fn an_agent_being_deleted_is_not_a_row() {
        let stored = vec![
            agent("a1", "alpha", "a1-slot", &["a1-slot"]),
            removing_agent("ag", "gone"),
            agent("a2", "beta", "a2-slot", &["a2-slot"]),
        ];
        let dux = dux_that_takes(vec![sessions(&stored)], &[], "manual");
        let refused = agents_move(&dux.client, "gone", MoveTo::Top).unwrap_err();
        assert_eq!(refused.exit, Exit::Failed);
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));

        let planned =
            agents_move(&dux.client, "beta", at(2)).expect("the removing agent is not counted");
        assert_eq!(
            planned.nothing_message(),
            Some("Agent beta is already at position 2 of 2 in the sidebar, so nothing moved.\n")
        );
    }

    #[test]
    fn a_stale_sidebar_says_to_run_it_again_and_applies_nothing() {
        let dux = dux(
            vec![sessions(&two_agents())],
            &[],
            "name",
            |seen| match seen.path.as_str() {
                path if path.starts_with("/api/v1/sidebar/order") => Reply::with_headers(
                    409,
                    &[
                        (crate::answer::REASON_HEADER, "changed".to_string()),
                        (crate::answer::SUBJECT_HEADER, "list".to_string()),
                    ],
                    r#"{"error":"changed","message":"The list changed."}"#,
                ),
                _ => Reply::json(202, RECORD),
            },
        );
        let planned = agents_move(&dux.client, "alpha", MoveTo::Down).unwrap();
        let refused = apply(&dux, &planned).unwrap_err();
        assert_eq!(refused.exit, Exit::Failed);
        assert!(
            refused.message.contains("sidebar's list changed")
                && refused.message.contains("Run the command again"),
            "{}",
            refused.message
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
    }

    #[test]
    fn a_stale_project_list_says_to_run_it_again() {
        let dux = dux(Vec::new(), &[], "manual", |seen| match seen.path.as_str() {
            "/api/v1/projects" => Reply::json(
                200,
                r#"[{"id":"p1","name":"one","path":"/src/one"},{"id":"p2","name":"two","path":"/src/two"}]"#,
            ),
            path if path.starts_with("/api/v1/projects/reorder") => Reply::with_headers(
                409,
                &[
                    (crate::answer::REASON_HEADER, "changed".to_string()),
                    (crate::answer::SUBJECT_HEADER, "list".to_string()),
                ],
                r#"{"error":"changed","message":"The list changed."}"#,
            ),
            _ => Reply::json(202, RECORD),
        });
        let planned = projects_move(&dux.client, "two", MoveTo::Top).unwrap();
        let refused = apply(&dux, &planned).unwrap_err();
        assert_eq!(refused.exit, Exit::Failed);
        assert!(
            refused.message.contains("project list changed")
                && refused.message.contains("Run the command again"),
            "{}",
            refused.message
        );
        let body = body(&posts(&dux)[0]);
        assert_eq!(body["expected_project_ids"], json!(["p1", "p2"]));
        assert_eq!(body["project_ids"], json!(["p2", "p1"]));
    }

    #[test]
    fn a_stale_tab_strip_says_to_run_it_again() {
        let dux = dux(
            vec![sessions(&[agent(
                "a1",
                "alpha",
                "a1-slot",
                &["a1-slot", "a1-t2", "a1-t3"],
            )])],
            &[],
            "manual",
            |seen| match seen.path.as_str() {
                path if path.starts_with("/api/v1/sessions/a1/tabs/reorder") => {
                    Reply::with_headers(
                        409,
                        &[
                            (crate::answer::REASON_HEADER, "changed".to_string()),
                            (crate::answer::SUBJECT_HEADER, "list".to_string()),
                        ],
                        r#"{"error":"changed","message":"The strip changed."}"#,
                    )
                }
                _ => Reply::json(202, RECORD),
            },
        );
        let planned =
            tabs_move(&dux.client, "a1", "a1-t2", MoveTo::Up, IfAttached::Refuse).unwrap();
        let refused = apply(&dux, &planned).unwrap_err();
        assert_eq!(refused.exit, Exit::Failed);
        assert!(
            refused.message.contains("agent's tabs changed")
                && refused.message.contains("Run the command again"),
            "{}",
            refused.message
        );
        let body = body(&posts(&dux)[0]);
        assert_eq!(
            body["expected_tab_ids"],
            json!(["a1-slot", "a1-t2", "a1-t3"])
        );
    }

    #[test]
    fn a_driven_send_goes_ahead_only_when_told_to() {
        let strip = || {
            sessions(&[agent(
                "a1",
                "alpha",
                "a1-slot",
                &["a1-slot", "a1-t2", "a1-t3"],
            )])
        };
        let driven =
            "This agent is being driven by another device, so dux did not make the change.";
        let refusing = dux(vec![strip()], &[], "manual", |seen| {
            if seen.path.contains("force_connected=true") {
                Reply::json(202, RECORD)
            } else if seen.path.starts_with("/api/v1/sessions/a1/tabs/reorder") {
                Reply::with_headers(
                    423,
                    &[(crate::answer::REASON_HEADER, "driven".to_string())],
                    driven,
                )
            } else {
                Reply::json(202, RECORD)
            }
        });
        let planned = tabs_move(
            &refusing.client,
            "a1",
            "a1-t2",
            MoveTo::Up,
            IfAttached::Refuse,
        )
        .unwrap();
        let refused = apply(&refusing, &planned).unwrap_err();
        assert_eq!(refused.exit, Exit::Refused);
        assert!(
            refused.message.contains("--dangerously-ignore-connected"),
            "{}",
            refused.message
        );

        let forced = dux(vec![strip()], &[], "manual", |seen| {
            if seen.path.contains("force_connected=true") {
                Reply::json(202, RECORD)
            } else {
                Reply::with_headers(
                    423,
                    &[(crate::answer::REASON_HEADER, "driven".to_string())],
                    driven,
                )
            }
        });
        let planned = tabs_move(
            &forced.client,
            "a1",
            "a1-t2",
            MoveTo::Up,
            IfAttached::GoAhead,
        )
        .unwrap();
        assert!(apply(&forced, &planned).is_ok());
        assert!(posts(&forced)[0].path.contains("force_connected=true"));
    }

    #[test]
    fn a_tab_moves_within_the_strip_and_the_slot_keeps_its_role() {
        let dux = dux_that_takes(
            vec![sessions(&[agent(
                "a1",
                "alpha",
                "a1-slot",
                &["a1-slot", "a1-t2", "a1-t3"],
            )])],
            &[],
            "manual",
        );
        let planned =
            tabs_move(&dux.client, "a1", "a1-t2", MoveTo::Up, IfAttached::Refuse).unwrap();
        let moved = apply(&dux, &planned).unwrap();
        assert!(
            moved.contains("to position 1 of 3 in agent alpha's tabs."),
            "{moved}"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(
            posts[0]
                .path
                .starts_with("/api/v1/sessions/a1/tabs/reorder")
        );
        assert_eq!(
            body(&posts[0])["tab_ids"],
            json!(["a1-t2", "a1-slot", "a1-t3"])
        );

        let planned = tabs_move(
            &dux.client,
            "a1",
            "a1-slot",
            MoveTo::Down,
            IfAttached::Refuse,
        )
        .unwrap();
        assert!(
            apply(&dux, &planned)
                .unwrap()
                .contains("It is still the agent's first tab")
        );
    }

    #[test]
    fn a_position_past_a_single_tab_is_refused() {
        let dux = dux_that_takes(
            vec![sessions(&[agent("a1", "alpha", "a1-slot", &["a1-slot"])])],
            &[],
            "manual",
        );
        let refused =
            tabs_move(&dux.client, "a1", "a1-slot", at(9), IfAttached::Refuse).unwrap_err();
        assert_eq!(refused.exit, Exit::Usage);
        assert!(
            refused.message.contains("Agent alpha has 1 tab"),
            "{}",
            refused.message
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));
    }

    #[test]
    fn a_multi_tab_terminal_row_is_one_sidebar_row_and_one_terminal_order() {
        let dux = dux_that_takes(
            vec![sessions(&two_agents())],
            &[
                terminal("t1", "project", "Terminal 1", Some(("trow-1", 0)), None),
                terminal("t2", "project", "Terminal 2", Some(("trow-1", 1)), None),
                terminal("t3", "project", "Terminal 3", Some(("trow-3", 0)), None),
                terminal("t4", "session", "Terminal 4", None, None),
            ],
            "manual",
        );
        let planned = terminals_move(&dux.client, "t1", MoveTo::Down).unwrap();
        let moved = apply(&dux, &planned).unwrap();
        assert_eq!(
            moved,
            "Moved Terminal 1 to position 2 of 4 in the sidebar. The sidebar is now in your own manual order.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        let body = body(&posts[0]);
        assert_eq!(body["terminal_ids"], json!(["t3", "t1", "t2", "t4"]));
    }

    #[test]
    fn a_project_moves_among_projects_in_one_request() {
        let dux = dux(Vec::new(), &[], "manual", |seen| match seen.path.as_str() {
            "/api/v1/projects" => Reply::json(
                200,
                r#"[{"id":"p1","name":"one","path":"/src/one"},{"id":"p2","name":"two","path":"/src/two"}]"#,
            ),
            _ => Reply::json(202, RECORD),
        });
        let planned = projects_move(&dux.client, "two", MoveTo::Top).unwrap();
        let moved = apply(&dux, &planned).unwrap();
        assert_eq!(
            moved,
            "Moved project two to position 1 of 2 among projects.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].path.starts_with("/api/v1/projects/reorder"));
        assert_eq!(body(&posts[0])["project_ids"], json!(["p2", "p1"]));
    }

    #[test]
    fn the_sort_changes_only_the_sort_and_says_what_the_dux_did() {
        const SORTED: &str = r#"{"id":"op-1","kind":"sidebar.sort","state":"succeeded","message":"Agent list now sorted by manual.","created":[],"removed":[],"parts":[]}"#;
        let dux = dux(Vec::new(), &[], "active", |_| Reply::json(202, SORTED));
        let planned = agents_sort(&dux.client, "active").unwrap();
        assert_eq!(
            apply(&dux, &planned).unwrap(),
            "The sidebar already sorts by \"active\", so nothing changed.\n"
        );
        assert!(posts(&dux).is_empty(), "{:?}", posts(&dux));

        let planned = agents_sort(&dux.client, "manual").unwrap();
        assert_eq!(
            apply(&dux, &planned).unwrap(),
            "Agent list now sorted by manual.\n"
        );
        let posts = posts(&dux);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].path.starts_with("/api/v1/ui/agent-sort"));
        assert_eq!(body(&posts[0]), json!({ "sort": "manual" }));
    }

    #[test]
    fn a_sort_the_dux_refuses_exits_with_its_reason() {
        const REFUSED: &str = r#"{"id":"op-1","kind":"sidebar.sort","state":"failed","message":"Unknown agent sort mystery. Expected one of: active.","created":[],"removed":[],"parts":[]}"#;
        let dux = dux(Vec::new(), &[], "active", |_| Reply::json(202, REFUSED));
        let planned = agents_sort(&dux.client, "mystery").unwrap();
        let refused = apply(&dux, &planned).unwrap_err();
        assert_eq!(refused.exit, Exit::Failed);
        assert!(
            refused.message.contains("Unknown agent sort mystery."),
            "{}",
            refused.message
        );
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{FakeDux, Reply, Seen, private_dir};

    const BUILD: &str = r#"{"version":"v1","process":"p","api":1}"#;
    const PROVIDERS: &str = r#"{"providers":[{"name":"claude"},{"name":"codex"}]}"#;
    const AGENTS: &str = r#"[
        {"id":"a1","title":"one","provider":"claude","auto_reopen_enabled":true,
         "rename_warning_pr":43,
         "workspace":{"kind":"managed","project_id":"p1","branch_name":"one","worktree_path":"/wt/one"},
         "status":"detached",
         "tabs":[{"id":"a1-slot","provider":"claude","created_at_ms":1},
                 {"id":"a1-b","provider":"codex","created_at_ms":2}]},
        {"id":"folder","title":null,"provider":"claude","auto_reopen_enabled":false,
         "workspace":{"kind":"folder","folder_path":"/home/me/f","folder_label":"~/f"},
         "status":"detached","tabs":[]}
    ]"#;
    const PROJECTS: &str = r#"[
        {"id":"p1","name":"app","path":"/src/app","default_provider":"claude",
         "explicit_default_provider":"codex","auto_reopen_agents":false,
         "startup_command":"make setup"},
        {"id":"p2","name":"blank","path":"/src/blank","default_provider":"claude",
         "explicit_default_provider":null,"auto_reopen_agents":null,
         "startup_command":null},
        {"id":"p3","name":"word","path":"/src/word","default_provider":"claude",
         "explicit_default_provider":null,"auto_reopen_agents":null,
         "startup_command":"none"},
        {"id":"p4","name":"lines","path":"/src/lines","default_provider":"claude",
         "explicit_default_provider":null,"auto_reopen_agents":null,
         "startup_command":"make deps\nmake setup"},
        {"id":"p5","name":"quoted","path":"/src/quoted","default_provider":"claude",
         "explicit_default_provider":null,"auto_reopen_agents":null,
         "startup_command":"\"./setup\" --fast"}
    ]"#;

    struct Dux {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    fn dux(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Dux {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/providers" => Reply::json(200, PROVIDERS),
            "/api/v1/projects" => Reply::json(200, PROJECTS),
            "/api/v1/sessions" => Reply::json(200, AGENTS),
            "/api/v1/sessions/a1/branch-pushed" => Reply::json(200, r#"{"pushed":true}"#),
            _ => answer(seen),
        });
        let lock_path = dir.path().join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        Dux {
            fake,
            client,
            _lock: lock,
            _dir: dir,
        }
    }

    fn reads() -> Dux {
        dux(|_| Reply::json(404, "{}"))
    }

    #[test]
    fn rename_plans_the_title_the_branch_and_the_warning_the_browser_shows() {
        let dux = reads();
        let planned = agents_rename(
            &dux.client,
            "a1",
            "new-name",
            crate::engine::BranchRename::AlsoTheBranch,
            IfAttached::Refuse,
        )
        .unwrap();
        assert_eq!(
            planned.question,
            "Rename agent one to new-name and its git branch one to new-name"
        );
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "Renames one on this machine only: pull request #43 and the pushed branch stay \
                 on the old name."
            )
        );
        assert_eq!(
            (planned.method, planned.path.as_str(), planned.body),
            (
                Method::Patch,
                "/api/v1/sessions/a1",
                Some(json!({ "title": "new-name", "rename_branch": true })),
            )
        );

        let title_only = agents_rename(
            &dux.client,
            "a1",
            "new-name",
            crate::engine::BranchRename::NameOnly,
            IfAttached::GoAhead,
        )
        .unwrap();
        assert_eq!(title_only.question, "Rename agent one to new-name");
        assert_eq!(title_only.notice, None);
        assert_eq!(
            (title_only.path.as_str(), title_only.body),
            (
                "/api/v1/sessions/a1?force_connected=true",
                Some(json!({ "title": "new-name", "rename_branch": false })),
            )
        );

        let standalone = agents_rename(
            &dux.client,
            "folder",
            "new-name",
            crate::engine::BranchRename::NameOnly,
            IfAttached::Refuse,
        )
        .unwrap();
        assert_eq!(
            standalone.question, "Rename agent f to new-name",
            "a standalone agent has no branch to rename"
        );
        assert_eq!(
            standalone.body,
            Some(json!({ "title": "new-name", "rename_branch": false }))
        );

        let refused = agents_rename(
            &dux.client,
            "folder",
            "new-name",
            crate::engine::BranchRename::AlsoTheBranch,
            IfAttached::Refuse,
        )
        .expect_err("a standalone agent has no branch");
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "Agent \"f\" is a standalone agent: it runs in a folder you chose and has no branch \
             of its own, so there is nothing to rename in git. Leave out --rename-branch to \
             rename only the agent."
        );
        assert!(
            dux.fake
                .seen()
                .iter()
                .all(|seen| seen.method == "GET" || seen.path == "/api/v1/build"),
            "nothing was sent: {:?}",
            dux.fake.seen()
        );
    }

    #[test]
    fn rename_refuses_an_empty_name_before_anything_is_sent() {
        let dux = reads();
        let refused = agents_rename(
            &dux.client,
            "a1",
            "  ",
            crate::engine::BranchRename::NameOnly,
            IfAttached::Refuse,
        )
        .expect_err("an empty name cannot be a rename");
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "An agent name cannot be empty. Type the name to rename the agent to."
        );
        assert!(
            dux.fake
                .seen()
                .iter()
                .all(|seen| seen.method == "GET" || seen.path == "/api/v1/build"),
            "nothing was sent: {:?}",
            dux.fake.seen()
        );
    }

    #[test]
    fn setting_an_agents_provider_and_auto_reopen_plans_one_patch() {
        let dux = reads();
        let planned = agents_set(
            &dux.client,
            "a1",
            Some("codex"),
            Some(true),
            IfAttached::Refuse,
        )
        .unwrap();
        assert_eq!(
            planned.question,
            "Change agent one's provider to codex and allow agent one to reopen when dux starts"
        );
        assert_eq!(
            (planned.method, planned.path.as_str(), planned.body.clone()),
            (
                Method::Patch,
                "/api/v1/sessions/a1",
                Some(json!({ "provider": "codex", "auto_reopen": true })),
            )
        );
        assert_eq!(
            planned.success,
            "Agent one now uses codex when it next starts. Startup auto-reopen is now enabled for \
             agent one. It comes back only if the global auto-reopen setting is on, its project \
             allows it, and it was running when dux stopped. A running agent keeps its current \
             provider until then."
        );

        let off = agents_set(&dux.client, "a1", None, Some(false), IfAttached::GoAhead).unwrap();
        assert_eq!(off.question, "Stop agent one reopening when dux starts");
        assert_eq!(off.body, Some(json!({ "auto_reopen": false })));
        assert_eq!(off.path, "/api/v1/sessions/a1?force_connected=true");
        assert_eq!(
            off.success,
            "Startup auto-reopen is now disabled for agent one, so it will not come back when dux \
             starts."
        );

        let standalone =
            agents_set(&dux.client, "folder", None, Some(true), IfAttached::Refuse).unwrap();
        assert_eq!(
            standalone.success,
            "Startup auto-reopen is now enabled for agent f. It comes back only if the global \
             auto-reopen setting is on and it was running when dux stopped."
        );
    }

    #[test]
    fn an_unknown_provider_is_refused_before_anything_is_asked_or_sent() {
        let dux = reads();
        for refused in [
            agents_set(&dux.client, "a1", Some("ghost"), None, IfAttached::Refuse).err(),
            tabs_set(&dux.client, "a1", "claude", "ghost", IfAttached::Refuse).err(),
            projects_set(
                &dux.client,
                "app",
                &ProjectChanges {
                    provider: Some(Some("ghost".to_string())),
                    ..ProjectChanges::default()
                },
            )
            .err(),
        ] {
            let refused = refused.expect("an unknown provider is refused");
            assert_eq!(refused.exit, Exit::Usage);
            assert_eq!(
                refused.message,
                "Provider \"ghost\" is not configured. Pick one of the configured providers."
            );
        }
        assert!(
            dux.fake.seen().iter().all(|seen| seen.method == "GET"),
            "nothing was sent: {:?}",
            dux.fake.seen()
        );
    }

    #[test]
    fn setting_a_tab_provider_addresses_the_tab_and_refuses_an_unknown_one() {
        let dux = reads();
        let planned = tabs_set(&dux.client, "a1", "codex", "claude", IfAttached::Refuse).unwrap();
        assert_eq!(
            planned.question,
            "Change the codex tab of agent one to claude"
        );
        assert_eq!(
            (planned.method, planned.path.as_str(), planned.body),
            (
                Method::Patch,
                "/api/v1/sessions/a1/tabs/a1-b",
                Some(json!({ "provider": "claude" })),
            )
        );
        assert_eq!(
            planned.success,
            "The codex tab of agent one now uses claude when it next starts. A running tab \
             keeps its current provider until then."
        );

        let refused = tabs_set(&dux.client, "a1", "missing", "claude", IfAttached::Refuse)
            .expect_err("the agent has no such tab");
        assert_eq!(refused.exit, Exit::Failed);
        assert!(
            refused
                .message
                .contains("no tab has the id or name missing"),
            "{}",
            refused.message
        );
        assert!(
            dux.fake.seen().iter().all(|seen| seen.method == "GET"),
            "nothing was sent: {:?}",
            dux.fake.seen()
        );
    }

    #[test]
    fn setting_a_project_plans_the_tri_state_fields() {
        let dux = reads();
        let planned = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(Some("claude".to_string())),
                auto_reopen: Some(false),
                startup_command: Some(None),
            },
        )
        .unwrap();
        assert_eq!(
            planned.question,
            "Set project app's default provider to claude and stop project app reopening its \
             agents when dux starts and clear project app's startup command"
        );
        assert_eq!(
            (planned.method, planned.path.as_str(), planned.body.clone()),
            (
                Method::Patch,
                "/api/v1/projects/p1",
                Some(json!({
                    "provider": "claude",
                    "auto_reopen_agents": false,
                    "startup_command": null,
                })),
            )
        );
        assert_eq!(
            planned.success,
            "Project app now uses claude for new agents. Startup auto-reopen is now disabled for \
             project app, so its agents will not come back when dux starts. Project app now runs \
             no startup command in new worktrees."
        );

        let reopen = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                auto_reopen: Some(true),
                ..ProjectChanges::default()
            },
        )
        .unwrap();
        assert_eq!(
            reopen.question,
            "Allow project app's agents to reopen when dux starts"
        );
        assert_eq!(
            reopen.success,
            "Startup auto-reopen is now enabled for project app. Its agents come back only if the \
             global auto-reopen setting is on, and then only those that allow it and were running \
             when dux stopped."
        );

        let inherit = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(None),
                ..ProjectChanges::default()
            },
        )
        .unwrap();
        assert_eq!(
            inherit.question,
            "Make project app use the global default provider"
        );
        assert_eq!(inherit.body, Some(json!({ "provider": null })));
        assert_eq!(
            inherit.success,
            "Project app now uses the global default provider for new agents."
        );
    }

    #[test]
    fn a_blank_startup_command_is_refused_before_anything_is_sent() {
        let dux = reads();
        let refused = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                startup_command: Some(Some("   ".to_string())),
                ..ProjectChanges::default()
            },
        )
        .expect_err("a blank startup command cannot be set");
        assert_eq!(refused.exit, Exit::Usage);
        assert!(
            refused.message.contains("--no-startup-command"),
            "{}",
            refused.message
        );
        assert!(
            dux.fake.seen().iter().all(|seen| seen.method == "GET"),
            "nothing was sent: {:?}",
            dux.fake.seen()
        );
    }

    use crate::client::stated::{OPERATION_HEADER, project_no_answer_sentence};

    /// [`super::perform_answered`] with a wait long enough for any answer here.
    fn perform_answered(client: &Client, change: &AnsweredChange) -> Result<String, CliError> {
        super::perform_answered(client, change, Duration::from_secs(10))
    }

    /// The reply of a project PATCH still writing `field`: accepted with its
    /// running record `op-9`, naming the field it stopped at and the others.
    fn still_writing_reply(field: &str, done: &[&str], not_tried: &[&str]) -> Reply {
        let mut headers = vec![
            (crate::client::stated::FIELD_HEADER, field.to_string()),
            (OPERATION_HEADER, "op-9".to_string()),
            ("location", "/api/v1/operations/op-9".to_string()),
        ];
        if !done.is_empty() {
            headers.push((crate::client::stated::DONE_HEADER, done.join(",")));
        }
        if !not_tried.is_empty() {
            headers.push((crate::client::stated::NOT_TRIED_HEADER, not_tried.join(",")));
        }
        Reply::with_headers(
            202,
            &headers,
            r#"{"id":"op-9","kind":"config.write","state":"running","message":"","created":[],"removed":[],"parts":[]}"#,
        )
    }

    fn record(state: &str, message: &str) -> Reply {
        Reply::json(
            200,
            &format!(
                r#"{{"id":"op-9","kind":"config.write","state":"{state}","message":"{message}","created":[],"removed":[],"parts":[]}}"#
            ),
        )
    }

    /// A setting still being written is waited for, and its late success is a
    /// success; nothing printed promises a later message.
    #[test]
    fn a_setting_still_being_written_waits_for_its_late_success() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => still_writing_reply("startup_command", &[], &[]),
            ("GET", path) if path.starts_with("/api/v1/operations/op-9") => record(
                "succeeded",
                "dux finished writing the startup command for project app to config.toml.",
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(&dux.client, "app", &startup_command("make setup")).unwrap();
        let printed = perform_answered(&dux.client, &planned).expect("saved");
        assert!(!printed.contains("says here"), "{printed}");
        assert_eq!(printed, format!("{}\n", planned.success));
    }

    /// A setting whose late write fails exits as failed with dux's sentence.
    #[test]
    fn a_setting_still_being_written_that_then_fails_is_a_failure() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => still_writing_reply("startup_command", &[], &[]),
            ("GET", path) if path.starts_with("/api/v1/operations/op-9") => record(
                "failed",
                "dux could not write the startup command to config.toml.",
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(&dux.client, "app", &startup_command("make setup")).unwrap();
        let failed = perform_answered(&dux.client, &planned).expect_err("failed");
        assert_eq!(failed.exit, Exit::Failed);
        assert_eq!(
            failed.message,
            "dux could not write the startup command to config.toml."
        );
    }

    /// A wait that runs out before dux says how the write ended is an unknown outcome.
    #[test]
    fn a_setting_still_being_written_past_the_wait_is_unknown() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => still_writing_reply("startup_command", &[], &[]),
            ("GET", path) if path.starts_with("/api/v1/operations/op-9") => record("running", ""),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(&dux.client, "app", &startup_command("make setup")).unwrap();
        let unknown = super::perform_answered(&dux.client, &planned, Duration::from_millis(600))
            .expect_err("unknown");
        assert_eq!(unknown.exit, Exit::Unknown);
        assert!(
            unknown.message.contains("outcome is unknown"),
            "{}",
            unknown.message
        );
    }

    /// A change that stopped at a field still being written, leaving fields after
    /// it unattempted, exits as partly applied and prints the record's sentence
    /// as it is, even once that field is saved.
    #[test]
    fn a_change_stopped_at_a_field_still_being_written_is_partly_applied() {
        const RECORD_MESSAGE: &str = "dux finished writing the auto-reopen setting for project \
                                      app to config.toml. Already saved before that: the default \
                                      provider. Not attempted: the startup command.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => {
                still_writing_reply("auto_reopen_agents", &["provider"], &["startup_command"])
            }
            ("GET", path) if path.starts_with("/api/v1/operations/op-9") => {
                record("succeeded", RECORD_MESSAGE)
            }
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(Some("claude".to_string())),
                auto_reopen: Some(false),
                startup_command: Some(Some("make setup".to_string())),
            },
        )
        .unwrap();
        let partly = perform_answered(&dux.client, &planned).expect_err("partly applied");
        assert_eq!(partly.exit, Exit::Failed);
        assert_eq!(partly.message, RECORD_MESSAGE);
    }

    /// A sentence that already names what was saved and what was never tried is
    /// printed once: the command adds nothing to it.
    #[test]
    fn a_change_whose_sentence_already_names_the_others_is_printed_once() {
        const SAID: &str = "The auto-reopen setting for project \"app\" was not saved: the session \
                            database could not be written: disk full. Already saved before that: \
                            the default provider. Not attempted: the startup command.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => Reply::with_headers(
                422,
                &[
                    (crate::answer::REASON_HEADER, "refused".to_string()),
                    (crate::client::stated::DONE_HEADER, "provider".to_string()),
                    (
                        crate::client::stated::NOT_TRIED_HEADER,
                        "startup_command".to_string(),
                    ),
                ],
                SAID,
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(Some("claude".to_string())),
                auto_reopen: Some(false),
                startup_command: Some(Some("make setup".to_string())),
            },
        )
        .unwrap();
        let refused = perform_answered(&dux.client, &planned).expect_err("refused");
        assert_eq!(refused.exit, Exit::Failed);
        assert_eq!(refused.message, SAID);
    }

    /// An agent partial stop whose sentence uses "dux changed … and that stays
    /// changed" is printed once with no clause appended by the command line.
    #[test]
    fn an_agent_partial_stop_is_printed_once_without_duplicating_applied_parts() {
        const DRIVEN: &str = "Only part of this request was applied. dux changed whether it \
                              reopens when dux starts and that stays changed; it did not change \
                              the provider. What stopped it: This agent is being driven from \
                              Firefox on Linux right now.";
        const REFUSED: &str = "Only part of this request was applied. dux changed whether it \
                               reopens when dux starts and that stays changed; it did not change \
                               the provider. What stopped it: Agent \"one\" is being deleted.";
        let driven_dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/sessions/a1") => Reply::with_headers(
                423,
                &stated("driven", "provider", &["auto_reopen"], &[]),
                DRIVEN,
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = agents_set(
            &driven_dux.client,
            "a1",
            Some("codex"),
            Some(true),
            IfAttached::Refuse,
        )
        .unwrap();
        let error = perform_answered(&driven_dux.client, &planned).expect_err("driven");
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(
            error.message,
            format!(
                "{DRIVEN}\nThe command line cannot take over. Add \
                 --dangerously-ignore-connected to make the change anyway."
            )
        );

        let refused_dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/sessions/a1") => Reply::with_headers(
                422,
                &stated("refused", "provider", &["auto_reopen"], &[]),
                &serde_json::json!({ "error": "refused", "message": REFUSED }).to_string(),
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = agents_set(
            &refused_dux.client,
            "a1",
            Some("codex"),
            Some(true),
            IfAttached::Refuse,
        )
        .unwrap();
        let error = perform_answered(&refused_dux.client, &planned).expect_err("refused");
        assert_eq!(error.exit, Exit::Failed);
        assert_eq!(error.message, REFUSED);
    }

    /// A record whose message already names what was saved and what was never
    /// tried is printed once: the command adds nothing to it.
    #[test]
    fn a_record_whose_message_already_names_the_others_is_printed_once() {
        const SAID: &str = "dux finished writing the auto-reopen setting for project app to \
                            config.toml. Already saved before that: the provider. Not attempted: \
                            the startup command.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => {
                still_writing_reply("auto_reopen_agents", &["provider"], &["startup_command"])
            }
            ("GET", path) if path.starts_with("/api/v1/operations/op-9") => {
                record("succeeded", SAID)
            }
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(Some("claude".to_string())),
                auto_reopen: Some(false),
                startup_command: Some(Some("make setup".to_string())),
            },
        )
        .unwrap();
        let partly = perform_answered(&dux.client, &planned).expect_err("partly applied");
        assert_eq!(partly.exit, Exit::Failed);
        assert_eq!(partly.message, SAID);
    }

    /// What a route states for a change that stopped at `field`.
    fn stated(
        reason: &str,
        field: &str,
        done: &[&str],
        not_tried: &[&str],
    ) -> Vec<(&'static str, String)> {
        let mut headers = vec![(crate::answer::REASON_HEADER, reason.to_string())];
        if !done.is_empty() {
            headers.push((crate::client::stated::DONE_HEADER, done.join(",")));
        }
        if !not_tried.is_empty() {
            headers.push((crate::client::stated::NOT_TRIED_HEADER, not_tried.join(",")));
        }
        headers.push((crate::client::stated::FIELD_HEADER, field.to_string()));
        headers
    }

    fn startup_command(command: &str) -> ProjectChanges {
        ProjectChanges {
            startup_command: Some(Some(command.to_string())),
            ..ProjectChanges::default()
        }
    }

    #[test]
    fn a_change_the_dux_refuses_prints_its_sentence_for_agents_and_projects() {
        const AGENT_REFUSAL: &str =
            "Agent \"one\" is being deleted, so its provider cannot change.";
        const PROJECT_REFUSAL: &str = "The startup command for project \"app\" was not saved: the \
                                       session database could not be written: disk full";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/sessions/a1") => {
                Reply::with_headers(422, &stated("refused", "provider", &[], &[]), AGENT_REFUSAL)
            }
            ("PATCH", "/api/v1/projects/p1") => Reply::with_headers(
                422,
                &stated("refused", "startup_command", &[], &[]),
                PROJECT_REFUSAL,
            ),
            _ => Reply::json(404, "{}"),
        });

        let agent = agents_set(&dux.client, "a1", Some("codex"), None, IfAttached::Refuse).unwrap();
        let refused = perform_answered(&dux.client, &agent).expect_err("the dux refused");
        assert_eq!(refused.exit, Exit::Failed);
        assert_eq!(refused.message, AGENT_REFUSAL);

        let project = projects_set(&dux.client, "app", &startup_command("make setup")).unwrap();
        let refused = perform_answered(&dux.client, &project).expect_err("the dux refused");
        assert_eq!(refused.exit, Exit::Failed);
        assert_eq!(refused.message, PROJECT_REFUSAL);
    }

    /// The route saves the provider, then auto-reopen, then the startup command,
    /// so a refusal at auto-reopen has saved the provider and never tried the rest.
    #[test]
    fn a_project_change_the_dux_applied_in_part_names_what_it_saved() {
        const PARTLY: &str = "The auto-reopen setting for project \"app\" was not saved: the \
                              session database could not be written: disk full Already saved \
                              before that: the default provider. Not attempted: the startup \
                              command.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => Reply::with_headers(
                422,
                &stated(
                    "refused",
                    "auto_reopen_agents",
                    &["provider"],
                    &["startup_command"],
                ),
                PARTLY,
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(Some("claude".to_string())),
                auto_reopen: Some(false),
                startup_command: Some(Some("make setup".to_string())),
            },
        )
        .unwrap();
        let refused = perform_answered(&dux.client, &planned).expect_err("applied in part");
        assert_eq!(refused.exit, Exit::Failed);
        assert_eq!(refused.message, PARTLY);
    }

    /// A field in the database but not in `config.toml` is a known outcome
    /// whatever its status: a failure, never an unknown one.
    #[test]
    fn a_setting_saved_to_the_database_but_not_the_config_file_is_a_failure() {
        const HALF: &str = "The startup command for project \"app\" was saved to the database, \
                            but config.toml could not be updated, so it can revert the next time \
                            dux starts: Permission denied (os error 13)";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => Reply::with_headers(
                500,
                &stated("half-saved", "startup_command", &[], &[]),
                HALF,
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(&dux.client, "app", &startup_command("make setup")).unwrap();
        let failed = perform_answered(&dux.client, &planned).expect_err("half saved");
        assert_eq!(failed.exit, Exit::Failed);
        assert_eq!(failed.message, HALF);
    }

    #[test]
    fn a_change_another_device_drives_is_refused_unless_the_flag_goes_ahead() {
        const DRIVEN: &str = "Another device is driving agent one, so nothing was changed.";
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/sessions/a1?force_connected=true") => {
                Reply::json(200, r#"{"provider_change":"pending_reconnect"}"#)
            }
            ("PATCH", "/api/v1/sessions/a1/tabs/a1-b?force_connected=true") => Reply::json(200, ""),
            ("PATCH", "/api/v1/sessions/a1" | "/api/v1/sessions/a1/tabs/a1-b") => {
                Reply::with_headers(
                    423,
                    &[(crate::answer::REASON_HEADER, "driven".to_string())],
                    DRIVEN,
                )
            }
            _ => Reply::json(404, "{}"),
        });

        let agent = agents_set(&dux.client, "a1", Some("codex"), None, IfAttached::Refuse).unwrap();
        let tab = tabs_set(&dux.client, "a1", "codex", "claude", IfAttached::Refuse).unwrap();
        for planned in [agent, tab] {
            let refused = perform_answered(&dux.client, &planned).expect_err("driven");
            assert_eq!(refused.exit, Exit::Refused);
            assert!(refused.message.starts_with(DRIVEN), "{}", refused.message);
            assert!(
                refused.message.contains("--dangerously-ignore-connected"),
                "{}",
                refused.message
            );
        }

        let forced =
            agents_set(&dux.client, "a1", Some("codex"), None, IfAttached::GoAhead).unwrap();
        assert_eq!(
            perform_answered(&dux.client, &forced).unwrap(),
            "Agent one now uses codex when it next starts. A running agent keeps its current \
             provider until then.\n"
        );
        let forced = tabs_set(&dux.client, "a1", "codex", "claude", IfAttached::GoAhead).unwrap();
        assert_eq!(
            perform_answered(&dux.client, &forced).unwrap(),
            "The codex tab of agent one now uses claude when it next starts. A running tab keeps \
             its current provider until then.\n"
        );
    }

    /// The project route's unknown outcome carries the browser's advice in its
    /// body; the command words its own sentence from what the dux stated.
    #[test]
    fn a_project_save_with_an_unknown_outcome_is_unknown_and_never_prints_browser_advice() {
        let browser = format!(
            "{} Already saved before that: the default provider.",
            project_no_answer_sentence("startup command")
        );
        let dux = dux(
            move |seen| match (seen.method.as_str(), seen.path.as_str()) {
                ("PATCH", "/api/v1/projects/p1") => Reply::with_headers(
                    503,
                    &stated("no-answer", "startup_command", &["provider"], &[]),
                    &browser,
                ),
                _ => Reply::json(404, "{}"),
            },
        );
        let planned = projects_set(
            &dux.client,
            "app",
            &ProjectChanges {
                provider: Some(Some("claude".to_string())),
                startup_command: Some(Some("make setup".to_string())),
                ..ProjectChanges::default()
            },
        )
        .unwrap();
        let unknown = perform_answered(&dux.client, &planned).expect_err("unknown");
        assert_eq!(unknown.exit, Exit::Unknown);
        assert_eq!(
            unknown.message,
            "This machine's dux stopped answering before it said whether the startup command was \
             changed, so it may or may not have been. Already changed before that: the \
             provider.\nCheck what is set now before running the command again."
        );
    }

    /// The agent and tab routes answer a dropped engine reply with a 503 that
    /// says the outcome may be unknown; what the dux states makes it unknown.
    #[test]
    fn an_agent_or_tab_change_the_engine_never_answered_is_unknown() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/sessions/a1") => Reply::with_headers(
                503,
                &stated("no-answer", "provider", &["auto_reopen"], &[]),
                "Only part of this request was applied. dux changed whether it reopens when dux \
                 starts and that stays changed; it did not change the provider. What stopped \
                 it: engine reply dropped",
            ),
            ("PATCH", "/api/v1/sessions/a1/tabs/a1-b") => Reply::with_headers(
                503,
                &stated("no-answer", "provider", &[], &[]),
                "engine reply dropped",
            ),
            _ => Reply::json(404, "{}"),
        });
        let agent = agents_set(
            &dux.client,
            "a1",
            Some("codex"),
            Some(true),
            IfAttached::Refuse,
        )
        .unwrap();
        let unknown = perform_answered(&dux.client, &agent).expect_err("unknown");
        assert_eq!(unknown.exit, Exit::Unknown);
        assert_eq!(
            unknown.message,
            "This machine's dux stopped answering before it said whether the provider was \
             changed, so it may or may not have been. Already changed before that: the startup \
             auto-reopen setting.\nCheck what is set now before running the command again."
        );
        let tab = tabs_set(&dux.client, "a1", "codex", "claude", IfAttached::Refuse).unwrap();
        let unknown = perform_answered(&dux.client, &tab).expect_err("unknown");
        assert_eq!(unknown.exit, Exit::Unknown);
        assert!(
            unknown.message.starts_with(
                "This machine's dux stopped answering before it said whether the provider was \
                 changed"
            ),
            "{}",
            unknown.message
        );
    }

    /// The exit code is what the dux states, never a guess from the status or
    /// from words in the sentence: the project route answers a request it could
    /// not hand to its engine with the browser's "may or may not" sentence.
    #[test]
    fn the_exit_code_follows_what_the_dux_states_not_words_in_the_sentence() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PATCH", "/api/v1/projects/p1") => Reply::with_headers(
                503,
                &stated("not-sent", "startup_command", &[], &[]),
                &project_no_answer_sentence("startup command"),
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = projects_set(&dux.client, "app", &startup_command("make setup")).unwrap();
        let failed = perform_answered(&dux.client, &planned).expect_err("not sent");
        assert_eq!(failed.exit, Exit::NotRunning);
        assert_eq!(
            failed.message,
            "This machine's dux could not hand the request to its engine, so the startup command \
             was not changed.\nRestart it, then try again."
        );
    }

    /// One reply means one exit code, whether a settings command or an
    /// existing changing command reads it.
    #[test]
    fn a_settings_command_reads_each_reply_as_the_changing_commands_do() {
        let replies = [
            ("refused", 422, Some("refused"), "No."),
            ("half saved", 500, Some("half-saved"), "Half."),
            ("no answer", 503, Some("no-answer"), "Gone."),
            ("not sent", 503, Some("not-sent"), "Gone."),
            (
                "unavailable",
                503,
                None,
                "the engine is unavailable; retry shortly",
            ),
            ("server error", 500, None, "Something broke."),
        ];
        for (what, status, reason, body) in replies {
            let headers =
                reason.map_or_else(Vec::new, |reason| stated(reason, "provider", &[], &[]));
            let dux = dux(move |seen| match seen.method.as_str() {
                "PATCH" => Reply::with_headers(status, &headers, body),
                _ => Reply::json(404, "{}"),
            });
            let planned =
                agents_set(&dux.client, "a1", Some("codex"), None, IfAttached::Refuse).unwrap();
            let answered = perform_answered(&dux.client, &planned).expect_err(what);
            let changed = dux
                .client
                .change(Method::Patch, "/api/v1/sessions/a1", None)
                .expect_err(what);
            assert_eq!(answered.exit, changed.exit, "{what}");
        }
    }

    /// Which settings route a row of [`answered_change_table`] calls.
    #[derive(Clone, Copy, Debug)]
    enum AnsweredRoute {
        Project,
        Agent,
        Tab,
    }

    /// One answer the project, agent, or tab PATCH route can give, and what
    /// [`super::perform_answered`] prints and exits with.
    struct AnsweredCase {
        route: AnsweredRoute,
        /// The fields the row's request sends.
        sent: &'static [&'static str],
        status: u16,
        reason: Option<&'static str>,
        subject: Option<&'static str>,
        field: Option<&'static str>,
        done: &'static [&'static str],
        not_tried: &'static [&'static str],
        body: &'static str,
        record_message: Option<&'static str>,
        exit: Exit,
        sentence: &'static str,
    }

    /// The answers `PATCH /projects/{id}`, `PATCH /sessions/{id}`, and
    /// `PATCH /sessions/{id}/tabs/{tab}` send under the scheme.
    const ANSWERED_CHANGE_TABLE: &[AnsweredCase] = &[
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["startup_command", "env"],
            status: 400,
            reason: Some("invalid"),
            subject: None,
            field: Some("env"),
            done: &[],
            not_tried: &["startup_command"],
            body: r#"{"error":"invalid","message":"That is not a valid environment variable name: use letters, digits and underscores, not starting with a digit. Nothing was changed. Not attempted: the startup command."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "That is not a valid environment variable name: use letters, digits and underscores, not starting with a digit. Nothing was changed. Not attempted: the startup command.",
        },
        AnsweredCase {
            route: AnsweredRoute::Agent,
            sent: &["provider", "auto_reopen"],
            status: 400,
            reason: Some("invalid"),
            subject: None,
            field: Some("provider"),
            done: &[],
            not_tried: &["auto_reopen"],
            body: r#"{"error":"invalid","message":"Provider \"frobnicate\" is not configured. Pick one of the configured providers. Not attempted: whether it reopens when dux starts."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "Provider \"frobnicate\" is not configured. Pick one of the configured providers. Not attempted: whether it reopens when dux starts.",
        },
        AnsweredCase {
            route: AnsweredRoute::Tab,
            sent: &["provider"],
            status: 404,
            reason: Some("unknown"),
            subject: Some("tab"),
            field: None,
            done: &[],
            not_tried: &[],
            body: r#"{"error":"unknown","message":"That tab is not there; it may have been closed. Check what exists now."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "That tab is not there; it may have been closed. Check what exists now.",
        },
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["provider", "auto_reopen_agents", "startup_command"],
            status: 409,
            reason: Some("in-the-way"),
            subject: None,
            field: Some("auto_reopen_agents"),
            done: &["provider"],
            not_tried: &["startup_command"],
            body: r#"{"error":"in-the-way","message":"Another change is still running here: an earlier change to the same thing is still being written to config.toml (operation op-7), so dux did not make this one. Try again once dux says that write has ended. Already saved before that: the default provider. Not attempted: the startup command."}"#,
            record_message: None,
            exit: Exit::Refused,
            sentence: "Another change is still running here: an earlier change to the same thing is still being written to config.toml (operation op-7), so dux did not make this one. Try again once dux says that write has ended. Already saved before that: the default provider. Not attempted: the startup command.",
        },
        AnsweredCase {
            route: AnsweredRoute::Tab,
            sent: &["provider"],
            status: 422,
            reason: Some("refused"),
            subject: None,
            field: Some("provider"),
            done: &[],
            not_tried: &[],
            body: r#"{"error":"refused","message":"Provider \"frobnicate\" is not configured. Pick one of the configured providers."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "Provider \"frobnicate\" is not configured. Pick one of the configured providers.",
        },
        AnsweredCase {
            route: AnsweredRoute::Agent,
            sent: &["auto_reopen", "provider"],
            status: 422,
            reason: Some("refused"),
            subject: None,
            field: Some("provider"),
            done: &["auto_reopen"],
            not_tried: &[],
            body: r#"{"error":"refused","message":"Only part of this request was applied. dux changed whether it reopens when dux starts and that stays changed; it did not change the provider. What stopped it: Agent \"one\" is being deleted."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "Only part of this request was applied. dux changed whether it reopens when dux starts and that stays changed; it did not change the provider. What stopped it: Agent \"one\" is being deleted.",
        },
        AnsweredCase {
            route: AnsweredRoute::Agent,
            sent: &["auto_reopen", "provider"],
            status: 423,
            reason: Some("driven"),
            subject: None,
            field: Some("provider"),
            done: &["auto_reopen"],
            not_tried: &[],
            body: "Only part of this request was applied. dux changed whether it reopens when dux starts and that stays changed; it did not change the provider. What stopped it: This agent is being driven from Firefox on Linux right now.",
            record_message: None,
            exit: Exit::Refused,
            sentence: "Only part of this request was applied. dux changed whether it reopens when dux starts and that stays changed; it did not change the provider. What stopped it: This agent is being driven from Firefox on Linux right now.\nThe command line cannot take over. Add --dangerously-ignore-connected to make the change anyway.",
        },
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["provider", "startup_command"],
            status: 500,
            reason: Some("failed"),
            subject: None,
            field: Some("startup_command"),
            done: &["provider"],
            not_tried: &[],
            body: r#"{"error":"failed","message":"The startup command for project \"app\" was not saved: the session database could not be written: disk full. Already saved before that: the default provider."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "The startup command for project \"app\" was not saved: the session database could not be written: disk full. Already saved before that: the default provider.",
        },
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["provider", "auto_reopen_agents", "startup_command"],
            status: 500,
            reason: Some("half-saved"),
            subject: None,
            field: Some("auto_reopen_agents"),
            done: &["provider"],
            not_tried: &["startup_command"],
            body: r#"{"error":"half-saved","message":"The auto-reopen setting for project \"app\" was saved to the database, but config.toml could not be updated, so it can revert the next time dux starts: Permission denied (os error 13). Already saved before that: the default provider. Not attempted: the startup command."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "The auto-reopen setting for project \"app\" was saved to the database, but config.toml could not be updated, so it can revert the next time dux starts: Permission denied (os error 13). Already saved before that: the default provider. Not attempted: the startup command.",
        },
        AnsweredCase {
            route: AnsweredRoute::Tab,
            sent: &["provider"],
            status: 503,
            reason: Some("no-answer"),
            subject: None,
            field: Some("provider"),
            done: &[],
            not_tried: &[],
            body: r#"{"error":"no-answer","message":"dux's engine stopped answering before it said whether the change was made, so it may or may not have been. Check what is set now before trying again."}"#,
            record_message: None,
            exit: Exit::Unknown,
            sentence: "This machine's dux stopped answering before it said whether the provider was changed, so it may or may not have been.\nCheck what is set now before running the command again.",
        },
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["provider", "auto_reopen_agents", "startup_command"],
            status: 503,
            reason: Some("no-answer"),
            subject: None,
            field: Some("auto_reopen_agents"),
            done: &["provider"],
            not_tried: &["startup_command"],
            body: r#"{"error":"no-answer","message":"The server stopped answering before it said whether the auto-reopen setting was saved, so it may or may not have been. Reopen Project settings to check what is saved now. Already saved before that: the default provider. Not attempted: the startup command."}"#,
            record_message: None,
            exit: Exit::Unknown,
            sentence: "This machine's dux stopped answering before it said whether the startup auto-reopen setting was changed, so it may or may not have been. Already changed before that: the provider. Not attempted: the startup command.\nCheck what is set now before running the command again.",
        },
        AnsweredCase {
            route: AnsweredRoute::Tab,
            sent: &["provider"],
            status: 503,
            reason: Some("not-sent"),
            subject: None,
            field: Some("provider"),
            done: &[],
            not_tried: &[],
            body: r#"{"error":"not-sent","message":"dux could not hand the request to its engine, so nothing was changed. Restart it, then try again."}"#,
            record_message: None,
            exit: Exit::NotRunning,
            sentence: "This machine's dux could not hand the request to its engine, so the provider was not changed.\nRestart it, then try again.",
        },
        AnsweredCase {
            route: AnsweredRoute::Agent,
            sent: &["auto_reopen", "provider"],
            status: 503,
            reason: Some("not-sent"),
            subject: None,
            field: Some("provider"),
            done: &["auto_reopen"],
            not_tried: &[],
            body: r#"{"error":"not-sent","message":"Only part of this request was applied. dux changed whether it reopens when dux starts and that stays changed; it did not change the provider. What stopped it: dux could not hand the rest of the request to its engine, so the rest was not changed. Restart it, then try again."}"#,
            record_message: None,
            exit: Exit::Failed,
            sentence: "This machine's dux could not hand the request to its engine, so the provider was not changed. Already changed before that: the startup auto-reopen setting.\nRestart it, then try again.",
        },
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["provider", "auto_reopen_agents", "startup_command"],
            status: 202,
            reason: None,
            subject: None,
            field: Some("auto_reopen_agents"),
            done: &["provider"],
            not_tried: &["startup_command"],
            body: r#"{"id":"op-9","kind":"config.write","state":"running","message":"dux is still writing the auto-reopen setting for project \"app\" to config.toml, because the disk is slow or another program or an earlier write holds the file; it says here when the write ends. Already saved before that: the default provider. Not attempted: the startup command.","created":[],"removed":[],"parts":[]}"#,
            record_message: Some(
                "dux finished writing the auto-reopen setting for project app to config.toml. Already saved before that: the default provider. Not attempted: the startup command.",
            ),
            exit: Exit::Failed,
            sentence: "dux finished writing the auto-reopen setting for project app to config.toml. Already saved before that: the default provider. Not attempted: the startup command.",
        },
        AnsweredCase {
            route: AnsweredRoute::Agent,
            sent: &["provider"],
            status: 201,
            reason: None,
            subject: None,
            field: None,
            done: &[],
            not_tried: &[],
            body: "{}",
            record_message: None,
            exit: Exit::Unknown,
            sentence: "This machine's dux answered the change with HTTP status 201, which is not the answer this change gets, so whether it was made is unknown.\nCheck before running it again.",
        },
        AnsweredCase {
            route: AnsweredRoute::Project,
            sent: &["provider"],
            status: 204,
            reason: None,
            subject: None,
            field: None,
            done: &[],
            not_tried: &[],
            body: "",
            record_message: None,
            exit: Exit::Unknown,
            sentence: "This machine's dux answered the change with HTTP status 204, which is not the answer this change gets, so whether it was made is unknown.\nCheck before running it again.",
        },
    ];

    /// The body a row's request sends, from the fields it sends.
    fn answered_request_body(route: AnsweredRoute, sent: &[&str]) -> Value {
        match route {
            AnsweredRoute::Project => {
                let mut body = serde_json::Map::new();
                for field in sent {
                    let value = match *field {
                        "provider" => json!("claude"),
                        "auto_reopen_agents" => json!(false),
                        "startup_command" => json!("make setup"),
                        "env" => json!({ "1BAD": "x" }),
                        other => panic!("a project request does not send {other}"),
                    };
                    body.insert((*field).to_string(), value);
                }
                Value::Object(body)
            }
            AnsweredRoute::Agent => {
                let mut body = serde_json::Map::new();
                for field in sent {
                    let value = match *field {
                        "provider" => json!("codex"),
                        "auto_reopen" => json!(true),
                        "title" => json!("one"),
                        other => panic!("an agent request does not send {other}"),
                    };
                    body.insert((*field).to_string(), value);
                }
                Value::Object(body)
            }
            AnsweredRoute::Tab => {
                assert_eq!(sent, ["provider"], "a tab request only sends its provider");
                json!({ "provider": "claude" })
            }
        }
    }

    /// The address a row's request goes to.
    fn answered_request_path(route: AnsweredRoute) -> &'static str {
        match route {
            AnsweredRoute::Project => "/api/v1/projects/p1",
            AnsweredRoute::Agent => "/api/v1/sessions/a1",
            AnsweredRoute::Tab => "/api/v1/sessions/a1/tabs/a1-b",
        }
    }

    /// The command line reads every answer the project, agent, and tab PATCH
    /// routes give now: exact exit code and printed sentence from status,
    /// `x-dux-reason`, `x-dux-field`, `x-dux-done`, and `x-dux-not-tried`.
    #[test]
    fn perform_answered_reads_the_project_agent_and_tab_answers_as_a_table() {
        use crate::answer::{REASON_HEADER, SUBJECT_HEADER};
        use crate::client::stated::{DONE_HEADER, FIELD_HEADER, NOT_TRIED_HEADER};

        for case in ANSWERED_CHANGE_TABLE {
            if case.status == 202 {
                assert!(case.reason.is_none(), "202 carries no x-dux-reason");
            }
            let mut headers = Vec::new();
            if let Some(reason) = case.reason {
                headers.push((REASON_HEADER, reason.to_string()));
            }
            if let Some(subject) = case.subject {
                headers.push((SUBJECT_HEADER, subject.to_string()));
            }
            if let Some(field) = case.field {
                headers.push((FIELD_HEADER, field.to_string()));
            }
            if !case.done.is_empty() {
                headers.push((DONE_HEADER, case.done.join(",")));
            }
            if !case.not_tried.is_empty() {
                headers.push((NOT_TRIED_HEADER, case.not_tried.join(",")));
            }
            if case.status == 202 {
                headers.push((OPERATION_HEADER, "op-9".to_string()));
                headers.push(("location", "/api/v1/operations/op-9".to_string()));
            }
            let status = case.status;
            let body = case.body;
            let record_message = case.record_message;
            let fake = dux(
                move |seen| match (seen.method.as_str(), seen.path.as_str()) {
                    ("PATCH", _) => Reply::with_headers(status, &headers, body),
                    ("GET", path) if path.starts_with("/api/v1/operations/op-9") => {
                        record("succeeded", record_message.unwrap_or_default())
                    }
                    _ => Reply::json(404, "{}"),
                },
            );
            let planned = AnsweredChange::new(
                "Change a setting".to_string(),
                Method::Patch,
                answered_request_path(case.route).to_string(),
                Some(answered_request_body(case.route, case.sent)),
                "Changed.".to_string(),
            );
            let error = perform_answered(&fake.client, &planned).expect_err("non-200 answer");
            assert_eq!(
                (error.exit, error.message.as_str()),
                (case.exit, case.sentence),
                "{:?} {} {:?}",
                case.route,
                case.status,
                case.reason
            );
        }
    }

    #[test]
    fn show_reads_the_settings_the_new_commands_change() {
        let dux = reads();
        let project = projects_show(&dux.client, "app").unwrap();
        for field in [
            "explicit_default_provider: codex",
            "inherits_default_provider: false",
            "auto_reopen: off",
            "startup_command: make setup",
            "startup_command_set: true",
        ] {
            assert!(project.contains(field), "missing {field} in {project}");
        }
        let blank = projects_show(&dux.client, "blank").unwrap();
        assert!(blank.contains("startup_command: (none)"), "{blank}");
        assert!(blank.contains("startup_command_set: false"), "{blank}");
        let word = projects_show(&dux.client, "word").unwrap();
        assert!(word.contains("startup_command: none"), "{word}");
        assert!(word.contains("startup_command_set: true"), "{word}");
        let lines = projects_show(&dux.client, "lines").unwrap();
        assert!(
            lines.contains("startup_command: \"make deps\\nmake setup\"\n"),
            "a command of several lines is one JSON string on one line: {lines}"
        );
        assert!(
            lines.lines().all(|line| line.contains(": ")),
            "every line is one field: {lines}"
        );
        let quoted = projects_show(&dux.client, "quoted").unwrap();
        assert!(
            quoted.contains(r#"startup_command: "\"./setup\" --fast""#),
            "a command that starts with a quote is a JSON string too: {quoted}"
        );
        let agent = agents_show(&dux.client, "a1").unwrap();
        assert!(agent.contains("auto_reopen: on"), "{agent}");
        let folder = agents_show(&dux.client, "folder").unwrap();
        assert!(folder.contains("auto_reopen: off"), "{folder}");
    }
}

#[cfg(test)]
mod repair_tests {
    use super::*;

    /// A recreate that succeeds outright prints its one sentence and nothing
    /// naming the folder; a partly done one still prints the part.
    #[test]
    fn a_plain_recreate_success_prints_only_its_sentence() {
        let record = |state: &str| -> OperationRecord {
            serde_json::from_str(&format!(
                r#"{{"id":"op-1","kind":"agent.recreate","state":"{state}",
                "message":"Recreated the working copy for agent web.",
                "parts":[{{"part":"worktree","subject":"/wt/web","outcome":"recreated"}}]}}"#
            ))
            .unwrap()
        };
        assert_eq!(
            report(&record("succeeded")).unwrap(),
            "Recreated the working copy for agent web.\n"
        );
        let partly = report(&record("partial")).unwrap_err();
        assert!(
            partly.to_string().contains("worktree: /wt/web recreated"),
            "{partly}"
        );
    }
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{FakeDux, Reply, Seen, private_dir};

    const BUILD: &str = r#"{"version":"v1","process":"p","api":1}"#;
    const PROJECTS: &str = r#"[
        {"id":"p1","name":"hello","path":"/src/hello","startup_command":"make setup"},
        {"id":"p2","name":"bare","path":"/src/bare"},
        {"id":"p3","name":"gone","path":"/src/gone","path_missing":true}
    ]"#;
    const AGENTS: &str = r#"[
        {"id":"a1","provider":"claude","status":"detached","workspace":{"kind":"managed",
         "project_id":"p1","branch_name":"feat","worktree_path":"/wt/feat",
         "worktree_missing":true,"recreate":{"restart_offer":["claude","codex"]}}},
        {"id":"a2","provider":"claude","status":"running","workspace":{"kind":"managed",
         "project_id":"p1","branch_name":"here","worktree_path":"/wt/here"}},
        {"id":"a3","provider":"claude","status":"detached","workspace":{"kind":"managed",
         "project_id":"p2","branch_name":"plain","worktree_path":"/wt/plain",
         "worktree_missing":true,"recreate":{"restart_offer":[]}}},
        {"id":"f1","provider":"claude","status":"detached","workspace":{"kind":"folder",
         "folder_path":"/home/me/notes","folder_label":"~/notes"}},
        {"id":"a4","provider":"claude","status":"detached","workspace":{"kind":"managed",
         "project_id":"p1","branch_name":"fresh","worktree_path":"/wt/fresh"}},
        {"id":"a5","provider":"claude","status":"detached","workspace":{"kind":"managed",
         "project_id":"p1","branch_name":"swapped","worktree_path":"/wt/swapped",
         "worktree_missing":true,"recreate":null,
         "recreate_refused":"dux will not put this working copy back."}}
    ]"#;
    const LOGS: &str = r#"{"entries":[
        {"name":"run-2.log","modified_at":"2026-12-05T10:00:00Z"},
        {"name":"run-1.log","modified_at":null}],
        "selected":{"name":"run-2.log","content":"ok\n"}}"#;

    struct Dux {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    fn dux(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Dux {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, PROJECTS),
            "/api/v1/sessions" => Reply::json(200, AGENTS),
            "/api/v1/sessions/a2/startup-logs" => Reply::json(200, LOGS),
            "/api/v1/sessions/a2/startup-logs/content?name=run-1.log" => {
                Reply::json(200, r#"{"name":"run-1.log","content":"first"}"#)
            }
            "/api/v1/projects/p2/startup-logs" => {
                Reply::json(200, r#"{"entries":[],"selected":null}"#)
            }
            // a4's folder went since the listing was made, which only a look sees.
            "/api/v1/sessions/a1/working-copy"
            | "/api/v1/sessions/a3/working-copy"
            | "/api/v1/sessions/a4/working-copy"
            | "/api/v1/sessions/a5/working-copy" => Reply::json(200, r#"{"missing":true}"#),
            "/api/v1/sessions/a2/working-copy" => Reply::json(200, r#"{"missing":false}"#),
            _ => answer(seen),
        });
        let lock_path = dir.path().join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        Dux {
            fake,
            client,
            _lock: lock,
            _dir: dir,
        }
    }

    fn reads() -> Dux {
        dux(|_| Reply::json(404, "{}"))
    }

    fn request(planned: &Planned) -> (Method, &str, Option<Value>) {
        (planned.method, planned.path.as_str(), planned.body.clone())
    }

    #[test]
    fn each_repair_plans_its_request_and_its_question() {
        let dux = reads();
        let c = &dux.client;

        let base = projects_set_base(c, "hello", "develop", IfAttached::Refuse).unwrap();
        assert_eq!(
            base.question,
            "Switch project hello's folder /src/hello to branch develop, and make develop the \
             branch its new agents start from"
        );
        assert_eq!(
            request(&base),
            (
                Method::Post,
                "/api/v1/projects/p1/base-branch",
                Some(json!({ "branch": "develop" }))
            )
        );

        let recreate = agents_recreate(c, "feat", RestartTabs::Leave, IfAttached::GoAhead).unwrap();
        assert_eq!(
            recreate.question,
            "Recreate agent feat's working copy at /wt/feat by checking its branch feat out \
             there again"
        );
        assert_eq!(
            request(&recreate),
            (
                Method::Post,
                "/api/v1/sessions/a1/recreate-working-copy?force_connected=true",
                Some(json!({ "restart_tabs": false }))
            )
        );
        let restarting =
            agents_recreate(c, "feat", RestartTabs::Restart, IfAttached::Refuse).unwrap();
        assert_eq!(
            restarting.question,
            "Recreate agent feat's working copy at /wt/feat by checking its branch feat out \
             there again, then stop and start again its claude and codex tabs, which cannot \
             follow the folder"
        );
        assert_eq!(restarting.body, Some(json!({ "restart_tabs": true })));
        assert_eq!(restarting.notice, None);
        let nothing_to_restart =
            agents_recreate(c, "plain", RestartTabs::Restart, IfAttached::Refuse).unwrap();
        assert_eq!(
            nothing_to_restart.notice.as_deref(),
            Some(
                "No running tab of agent plain needs a restart, so --restart-tabs changes nothing."
            )
        );
        let gone_since_listed =
            agents_recreate(c, "fresh", RestartTabs::Leave, IfAttached::Refuse).unwrap();
        assert_eq!(
            request(&gone_since_listed).1,
            "/api/v1/sessions/a4/recreate-working-copy"
        );

        let rerun = agents_startup_rerun(c, "here", IfAttached::Refuse).unwrap();
        assert_eq!(
            rerun.question,
            "Run project hello's startup command again in agent here's worktree /wt/here"
        );
        assert_eq!(
            request(&rerun),
            (
                Method::Post,
                "/api/v1/sessions/a2/rerun-startup-command",
                None
            )
        );

        let stop = agents_stop(c, "here", Force::Polite, IfAttached::Refuse).unwrap();
        let forced_stop = agents_stop(c, "here", Force::Forced, IfAttached::Refuse).unwrap();
        assert_eq!(stop.question, "Stop everything agent here runs");
        assert_eq!(stop.body, None);
        assert_eq!(
            forced_stop.question,
            "Stop everything agent here runs immediately, without waiting for its programs to \
             shut down"
        );
        assert_eq!(forced_stop.body, Some(json!({ "force": true })));
        assert_eq!(forced_stop.path, stop.path);

        let start = agents_start(c, "here", Force::Polite, IfAttached::Refuse).unwrap();
        let forced_start = agents_start(c, "here", Force::Forced, IfAttached::Refuse).unwrap();
        assert_eq!(start.question, "Start agent here");
        assert_eq!(start.body, Some(json!({ "force": false })));
        assert_eq!(
            forced_start.question,
            "End the provider agent here runs and start it fresh, without resuming its \
             conversation"
        );
        assert_eq!(forced_start.body, Some(json!({ "force": true })));
        assert_eq!(forced_start.path, start.path);
    }

    #[test]
    fn a_repair_that_cannot_apply_is_refused_before_anything_is_asked() {
        let dux = reads();
        let c = &dux.client;
        let refusals = [
            (
                projects_set_base(c, "hello", "  ", IfAttached::Refuse).unwrap_err(),
                Exit::Usage,
                "Name the branch to switch project hello to.".to_string(),
            ),
            (
                projects_set_base(c, "gone", "main", IfAttached::Refuse).unwrap_err(),
                Exit::Failed,
                "Project gone's folder /src/gone is gone, so there is no checkout to switch to \
                 another branch. Put the folder back, or remove the project."
                    .to_string(),
            ),
            (
                agents_recreate(c, "here", RestartTabs::Leave, IfAttached::Refuse).unwrap_err(),
                Exit::Failed,
                "dux looked, and agent here's working copy at /wt/here is there, so there is \
                 nothing to recreate: dux recreates a working copy only once its folder is gone."
                    .to_string(),
            ),
            (
                agents_recreate(c, "swapped", RestartTabs::Leave, IfAttached::Refuse).unwrap_err(),
                Exit::Failed,
                "dux did not recreate agent swapped's working copy at /wt/swapped: dux will not \
                 put this working copy back."
                    .to_string(),
            ),
            (
                agents_recreate(c, "notes", RestartTabs::Leave, IfAttached::Refuse).unwrap_err(),
                Exit::Usage,
                crate::engine::standalone_agent_refusal_in_folder(
                    "notes",
                    crate::engine::FolderMadeBy::User,
                    "recreate a working copy for",
                    "dux recreates only a worktree it manages for a project's agent.",
                )
                .plain(),
            ),
            (
                agents_startup_rerun(c, "notes", IfAttached::Refuse).unwrap_err(),
                Exit::Usage,
                crate::engine::standalone_agent_refusal_in_folder(
                    "notes",
                    crate::engine::FolderMadeBy::User,
                    "run a startup command for",
                    "A startup command provisions a new worktree, and this agent runs in a \
                     folder that already exists. Add its folder as a project if you want dux \
                     to provision worktrees for it.",
                )
                .plain(),
            ),
            (
                agents_startup_rerun(c, "plain", IfAttached::Refuse).unwrap_err(),
                Exit::Failed,
                "Project bare has no startup command, so there is nothing to run again. Set one \
                 with \"dux projects set p2 --startup-command <command>\"."
                    .to_string(),
            ),
            (
                agents_startup_logs(c, "notes", LogPick::Newest).unwrap_err(),
                Exit::Usage,
                crate::engine::standalone_agent_refusal_in_folder(
                    "notes",
                    crate::engine::FolderMadeBy::User,
                    "read startup command logs of",
                    "A startup command runs only in a worktree dux makes for a project's agent, \
                     so this agent has no startup command and no logs.",
                )
                .plain(),
            ),
        ];
        for (error, exit, message) in refusals {
            assert_eq!((error.exit, error.message), (exit, message));
        }
        assert!(
            dux.fake.seen().iter().all(|seen| seen.method == "GET"),
            "nothing was sent: {:?}",
            dux.fake.seen()
        );
    }

    fn record(state: &str, message: &str) -> String {
        format!(
            r#"{{"id":"op-7","kind":"agent.startup_rerun","state":"{state}","message":"{message}","created":[],"removed":[],"parts":[]}}"#
        )
    }

    /// Not waiting, a rerun still running prints only its id on standard
    /// output, as every other change does; one that already ended is reported
    /// as it ended.
    #[test]
    fn a_rerun_not_waited_for_prints_only_its_id() {
        let running = dux(|seen| match seen.path.as_str() {
            "/api/v1/sessions/a2/rerun-startup-command?operation=1" => {
                Reply::json(202, &record("running", ""))
            }
            "/api/v1/operations/op-7?wait_seconds=10" | "/api/v1/operations/op-7" => {
                Reply::json(200, &record("succeeded", "Startup command completed."))
            }
            _ => Reply::json(404, "{}"),
        });
        let planned = agents_startup_rerun(&running.client, "here", IfAttached::Refuse).unwrap();
        assert_eq!(perform(&running.client, &planned, None).unwrap(), "op-7\n");

        let ended = dux(|seen| match seen.path.as_str() {
            "/api/v1/sessions/a2/rerun-startup-command?operation=1" => {
                Reply::json(202, &record("failed", "Could not start the run."))
            }
            _ => Reply::json(404, "{}"),
        });
        let planned = agents_startup_rerun(&ended.client, "here", IfAttached::Refuse).unwrap();
        let error = perform(&ended.client, &planned, None).unwrap_err();
        assert_eq!(error.exit, Exit::Failed);
        assert!(
            error.message.contains("Could not start the run."),
            "{}",
            error.message
        );
    }

    /// While another device drives what a repair changes, the dux refuses it
    /// with its own sentence and the command exits with the refusal's code.
    #[test]
    fn a_repair_of_a_driven_row_is_refused_in_the_duxs_own_sentence() {
        let driven = dux(|seen| match seen.path.as_str() {
            "/api/v1/sessions/a2/rerun-startup-command?operation=1" => Reply::with_headers(
                423,
                &[(crate::answer::REASON_HEADER, "driven".to_string())],
                r#"{"message":"Agent here is being driven from another device."}"#,
            ),
            _ => Reply::json(404, "{}"),
        });
        let planned = agents_startup_rerun(&driven.client, "here", IfAttached::Refuse).unwrap();
        let error = perform(&driven.client, &planned, Some(Duration::from_secs(5))).unwrap_err();
        assert_eq!(error.exit, Exit::Refused);
        assert!(
            error
                .message
                .starts_with("Agent here is being driven from another device.\n"),
            "{}",
            error.message
        );
    }

    #[test]
    fn startup_logs_print_the_newest_a_named_one_or_the_list() {
        let dux = reads();
        let c = &dux.client;
        assert_eq!(
            agents_startup_logs(c, "here", LogPick::Newest).unwrap(),
            "ok\n"
        );
        assert_eq!(
            agents_startup_logs(c, "here", LogPick::List).unwrap(),
            "NAME        MODIFIED\nrun-2.log   2026-12-05T10:00:00Z\nrun-1.log\n"
        );
        assert_eq!(
            agents_startup_logs(c, "here", LogPick::Named("run-1.log")).unwrap(),
            "first\n"
        );
        let unknown = agents_startup_logs(c, "here", LogPick::Named("nope")).unwrap_err();
        assert_eq!(
            (unknown.exit, unknown.message.as_str()),
            (
                Exit::Failed,
                "Agent here has no startup command log named nope. List its logs with \"dux \
                 agents startup logs a2 --list\"."
            )
        );
        let none = projects_startup_logs(c, "bare", LogPick::Newest).unwrap_err();
        assert_eq!(
            (none.exit, none.message.as_str()),
            (
                Exit::Failed,
                "Project bare has no startup command log yet: its startup command has not run."
            )
        );
        assert_eq!(
            projects_startup_logs(c, "bare", LogPick::List).unwrap(),
            "NAME   MODIFIED\n"
        );
    }

    #[test]
    fn a_tabs_state_climbs_the_agents_ladder() {
        let state = |facts: &str| {
            let tab: Tab = serde_json::from_str(&format!(
                r#"{{"id":"t","provider":"claude","has_live_process":true{facts}}}"#
            ))
            .expect("a tab");
            tab.state()
        };
        assert_eq!(state(""), "running");
        assert_eq!(state(r#","turn_failed":true"#), "failed");
        assert_eq!(state(r#","turn_failed":true,"working":true"#), "working");
        assert_eq!(
            state(r#","turn_failed":true,"turn_failed_unseen":true,"working":true"#),
            "failed"
        );
        assert_eq!(
            state(r#","turn_failed":true,"turn_failed_unseen":true,"needs_attention":true"#),
            "needs you"
        );
    }
}

#[cfg(test)]
mod external_worktree_tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};

    const PROJECTS: &str = r#"[{"id":"p1","name":"app","path":"/src/app"}]"#;
    /// A sessions reply holding one agent of each kind, the last in a worktree
    /// the person made, as the dux sends it.
    const SESSIONS: &str = r#"[
        {"id":"a1","title":"feat","provider":"claude","status":"detached","workspace":{"kind":"managed","project_id":"p1","branch_name":"feat","worktree_path":"/wt/feat"}},
        {"id":"a2","title":"otter","provider":"claude","status":"detached","workspace":{"kind":"folder","folder_path":"/home/me/otter","folder_label":"~/otter","created_by_dux":false}},
        {"id":"a3","provider":"claude","status":"detached","workspace":{"kind":"external","project_id":"p1","branch_name":"spike","initial_branch":"spike","source_branch":"main","worktree_path":"/home/me/src/app-spike","worktree_label":"~/src/app-spike","repo_status":"working_repo","quiet_reason":"","no_branch_checked_out":false}}
    ]"#;

    /// `run` against a dux holding [`SESSIONS`], and every request it received.
    fn against_dux<T>(run: impl FnOnce(&Client) -> T) -> (T, Vec<String>) {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, PROJECTS),
            "/api/v1/sessions" => Reply::json(200, SESSIONS),
            "/api/v1/projects/p1/delete-worktrees" => Reply::json(
                200,
                r#"{"removed":["/wt/feat"],"holding":[],"holding_others":[],
                    "persons":["/home/me/src/app-spike"],"lost_commits":[]}"#,
            ),
            "/api/v1/sessions/a1/uncommitted-files" | "/api/v1/sessions/a3/uncommitted-files" => {
                Reply::json(
                    200,
                    r#"{"uncommitted_files":3,"uncommitted_files_error":null}"#,
                )
            }
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.path().join("dux.lock");
        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        let answer = run(&client);
        let asked = fake
            .seen()
            .into_iter()
            .map(|seen| format!("{} {}", seen.method, seen.path))
            .collect();
        (answer, asked)
    }

    fn rm(
        client: &Client,
        worktree: Worktrees,
        branch: Option<bool>,
        folder: Option<bool>,
    ) -> Result<Planned, CliError> {
        agents_rm(
            client,
            "spike",
            worktree,
            branch,
            None,
            folder,
            IfAttached::Refuse,
        )
    }

    #[test]
    fn listing_and_showing_read_an_agent_in_the_persons_own_worktree() {
        let ((listed, json, shown, projects), _) = against_dux(|client| {
            (
                agents_ls(client, None, AgentColumns::All, Shape::Table).unwrap(),
                agents_ls(client, Some("app"), AgentColumns::All, Shape::Json).unwrap(),
                agents_show(client, "a3").unwrap(),
                projects_ls(client, Shape::Json).unwrap(),
            )
        });
        let row = listed
            .lines()
            .find(|line| line.starts_with("a3"))
            .unwrap_or_else(|| panic!("{listed}"));
        assert!(row.contains("spike"), "{row}");
        assert!(row.contains("app (your own worktree)"), "{row}");
        assert!(row.contains("/home/me/src/app-spike"), "{row}");
        let rows: Vec<Value> = serde_json::from_str(&json).unwrap();
        let ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            ["a1", "a3"],
            "the project's agents, the person's worktree among them"
        );
        assert_eq!(rows[1]["workspace"], "external worktree");
        assert_eq!(rows[1]["branch"], "spike");
        for line in [
            "workspace: external worktree",
            "project: p1",
            "branch: spike",
            "worktree_path: /home/me/src/app-spike",
            "note: You made this worktree, so dux never deletes it or its branch.",
        ] {
            assert!(
                shown.lines().any(|shown| shown == line),
                "{line} in {shown}"
            );
        }
        let projects: Vec<Value> = serde_json::from_str(&projects).unwrap();
        assert_eq!(projects[0]["agents"], 2);
    }

    #[test]
    fn deleting_the_persons_worktree_is_refused_before_anything_is_asked() {
        let (refused, asked) = against_dux(|client| {
            [
                rm(client, Worktrees::Delete, None, None),
                rm(client, Worktrees::Delete, Some(false), None),
            ]
            .map(|planned| planned.unwrap_err())
        });
        for refused in refused {
            assert_eq!(refused.exit, Exit::Usage);
            assert_eq!(
                refused.message,
                "dux did not delete agent spike: it runs in ~/src/app-spike, a worktree you \
                 made on branch spike. dux did not create that worktree and never deletes it or \
                 its branch. Leave out --delete-worktree to delete the agent alone; the worktree \
                 and its branch stay as they are."
            );
        }
        assert!(
            asked
                .iter()
                .all(|asked| asked.starts_with("GET ") && !asked.contains("a3/")),
            "only the lists are read: {asked:?}"
        );
    }

    #[test]
    fn deleting_the_persons_branch_is_refused_before_anything_is_asked() {
        let (refused, asked) = against_dux(|client| {
            [
                rm(client, Worktrees::Delete, Some(true), None),
                agents_rm(
                    client,
                    "spike",
                    Worktrees::Delete,
                    None,
                    Some(true),
                    None,
                    IfAttached::Refuse,
                ),
            ]
            .map(|planned| planned.unwrap_err())
        });
        for refused in refused {
            assert_eq!(refused.exit, Exit::Usage);
            assert_eq!(
                refused.message,
                "dux did not delete agent spike: it runs in ~/src/app-spike, a worktree you \
                 made on branch spike. dux did not create that worktree and never deletes it or \
                 its branch. Leave out --delete-worktree and the branch flags to delete the \
                 agent alone; the worktree and its branch stay as they are."
            );
        }
        assert!(
            !asked.iter().any(|asked| asked.contains("a3/")),
            "{asked:?}"
        );
    }

    #[test]
    fn deleting_the_persons_worktree_as_a_folder_is_refused() {
        let (refused, _) =
            against_dux(|client| rm(client, Worktrees::Keep, None, Some(true)).unwrap_err());
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "dux did not delete agent spike: it runs in ~/src/app-spike, a worktree you made \
             on branch spike. dux did not create that worktree and never deletes it or its \
             branch. Leave out --delete-folder to delete the agent alone; the worktree and its \
             branch stay as they are."
        );
    }

    #[test]
    fn a_plain_delete_says_the_worktree_and_its_branch_stay() {
        let ((plain, kept), asked) = against_dux(|client| {
            (
                rm(client, Worktrees::Keep, None, None).unwrap(),
                rm(client, Worktrees::Keep, Some(false), Some(false)).unwrap(),
            )
        });
        for planned in [plain, kept] {
            assert_eq!(
                planned.question,
                "Delete agent spike, keeping its worktree ~/src/app-spike and its branch spike, \
                 which you made and dux never deletes"
            );
            assert_eq!(planned.path, "/api/v1/sessions/a3?delete_worktree=false");
            assert!(planned.notice.is_none());
        }
        assert!(
            !asked.iter().any(|asked| asked.contains("a3/")),
            "{asked:?}"
        );
    }

    /// Removing the project with its worktrees counts the uncommitted files
    /// only of the worktrees that go, never the person's own.
    #[test]
    fn removing_the_project_counts_nothing_in_the_persons_worktree() {
        let (planned, asked) = against_dux(|client| {
            projects_rm(client, "app", Worktrees::Delete, IfAttached::Refuse).unwrap()
        });
        assert_eq!(
            planned.notice.as_deref(),
            Some(
                "The worktree at /wt/feat is deleted.\n\
                 The worktree you made at ~/src/app-spike stays as it is.\n\
                 3 files in feat aren't committed and will be deleted."
            )
        );
        assert_eq!(
            planned.question,
            "Remove project app and delete its agents and the worktrees dux made for them"
        );
        assert!(
            !asked.iter().any(|asked| asked.contains("a3/")),
            "{asked:?}"
        );
    }

    #[test]
    fn renaming_the_persons_branch_is_refused() {
        let ((refused, renamed), _) = against_dux(|client| {
            (
                agents_rename(
                    client,
                    "spike",
                    "tidy",
                    crate::engine::BranchRename::AlsoTheBranch,
                    IfAttached::Refuse,
                )
                .unwrap_err(),
                agents_rename(
                    client,
                    "spike",
                    "tidy",
                    crate::engine::BranchRename::NameOnly,
                    IfAttached::Refuse,
                )
                .unwrap(),
            )
        });
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "dux did not rename agent spike: its branch spike belongs to ~/src/app-spike, a \
             worktree you made, and dux never renames it. Leave out --rename-branch to rename \
             only the agent."
        );
        assert_eq!(renamed.question, "Rename agent spike to tidy");
    }

    #[test]
    fn recreating_the_persons_worktree_is_refused() {
        let (refused, asked) = against_dux(|client| {
            agents_recreate(client, "spike", RestartTabs::Leave, IfAttached::Refuse).unwrap_err()
        });
        assert_eq!(refused.exit, Exit::Usage);
        assert_eq!(
            refused.message,
            "dux did not recreate a working copy for agent spike: it runs in ~/src/app-spike, \
             a worktree you made, and dux recreates only a worktree it manages. Bring the \
             worktree back with git, or delete this agent."
        );
        assert!(
            !asked.iter().any(|asked| asked.contains("a3/")),
            "{asked:?}"
        );
    }
}
