//! The domain records both surfaces share: projects, agent sessions and their
//! tabs, providers, changed files and the runtime state around them.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};

use crate::ids::TabIdRef;
use crate::pty::PtyClient;

/// Whether an agent should be running: what auto-reopen brings back on the
/// next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesiredRunning {
    /// It should be running.
    Running,
    /// It was stopped on purpose.
    Stopped,
}

impl DesiredRunning {
    /// Whether the agent should be running.
    pub fn is_running(self) -> bool {
        self == Self::Running
    }
}

/// Whether startup auto-reopen is switched on for one agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoReopen {
    /// Reopen it when dux starts.
    Enabled,
    /// Leave it stopped when dux starts.
    Disabled,
}

/// How a provider launch starts its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationStart {
    /// Continue the provider's previous conversation in this directory.
    Resume,
    /// Start a new conversation.
    Fresh,
}

impl ConversationStart {
    /// Whether the launch continues the previous conversation.
    pub fn is_resume(self) -> bool {
        self == Self::Resume
    }
}

/// GitHub CLI availability, last-known-good: a decisive probe replaces it and a
/// transient failure leaves the previous value. Probed at startup, on switching
/// the integration on, and on every config reload, on both surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GhStatus {
    /// Not yet checked.
    #[default]
    Unknown,
    /// `gh` binary not found on PATH.
    NotInstalled,
    /// `gh` found, and it said plainly that nobody is logged in. Authoritative,
    /// but dux still re-checks on its timer, since `gh auth login` ends this state.
    NotAuthenticated,
    /// `gh` found, but it could not be consulted: a timeout, a failure to launch,
    /// a rate limit or a network fault. NOT authoritative, and re-probed on a
    /// timer; recording it as [`Self::NotAuthenticated`] once latched a momentary
    /// HTTP 403 into "logged out" for the whole run.
    Unreachable,
    /// `gh` installed and authenticated.
    Available,
}

/// State of a GitHub pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PrState {
    /// The pull request is open and ready for review. The default, because it
    /// is the state every pull request starts in.
    #[default]
    Open,
    /// The pull request is open as a draft.
    Draft,
    /// The pull request was merged.
    Merged,
    /// The pull request was closed without merging.
    Closed,
}

impl PrState {
    /// The lowercase word both surfaces print for the state.
    #[must_use]
    pub fn word(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Draft => "draft",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    /// The state text the database and GitHub use, which has no draft: a draft is
    /// stored as `OPEN` with a separate flag, so an older dux reads it as open.
    #[must_use]
    pub fn stored_text(&self) -> &'static str {
        match self {
            Self::Open | Self::Draft => "OPEN",
            Self::Merged => "MERGED",
            Self::Closed => "CLOSED",
        }
    }
}

/// Cached information about a GitHub pull request associated with a session:
/// one answer from GitHub.
#[derive(Clone, Debug, Default)]
pub struct PrInfo {
    /// The pull request's number.
    pub number: u64,
    /// Whether it is open, merged or closed, as GitHub reports it. Never
    /// [`PrState::Draft`]: an open draft is `Open` with [`Self::is_draft`] set.
    pub state: PrState,
    /// Whether an open pull request is a draft (GraphQL `isDraft`).
    pub is_draft: bool,
    /// The pull request's title.
    pub title: String,
    /// The GitHub host it lives on.
    pub host: String,
    /// The repository, as `owner/name`.
    pub owner_repo: String,
    /// The pull request's web address.
    pub url: String,
    /// The branch the pull request merges from (GraphQL `headRefName`), when
    /// the answer said.
    pub head_branch: Option<String>,
    /// When it was opened on GitHub, when the answer said.
    pub gh_created_at: Option<DateTime<Utc>>,
    /// When GitHub last changed it, when the answer said.
    pub gh_updated_at: Option<DateTime<Utc>>,
    /// When it was closed, when the answer said.
    pub gh_closed_at: Option<DateTime<Utc>>,
    /// When it was merged, when the answer said.
    pub gh_merged_at: Option<DateTime<Utc>>,
}

/// Which pull request a row is: host, repository and number. Two keys are equal
/// when host and repository match ignoring ASCII case, as GitHub treats them.
#[derive(Clone, Debug)]
pub struct PrKey {
    /// The GitHub host.
    pub host: String,
    /// The repository, as `owner/name`.
    pub owner_repo: String,
    /// The pull request's number.
    pub number: u64,
}

impl PrKey {
    /// The key for pull request `number` in `owner_repo` on `host`.
    pub fn new(host: impl Into<String>, owner_repo: impl Into<String>, number: u64) -> Self {
        Self {
            host: host.into(),
            owner_repo: owner_repo.into(),
            number,
        }
    }
}

impl PartialEq for PrKey {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number
            && self.host.eq_ignore_ascii_case(&other.host)
            && self.owner_repo.eq_ignore_ascii_case(&other.owner_repo)
    }
}

impl Eq for PrKey {}

impl std::hash::Hash for PrKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.number.hash(state);
        self.host.to_ascii_lowercase().hash(state);
        self.owner_repo.to_ascii_lowercase().hash(state);
    }
}

/// An agent's pull-request preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrPrefs {
    /// How its pull requests are ordered.
    pub sort_mode: crate::pr_list::PrSortMode,
    /// Set when the agent had pull-request detection switched off: a pull
    /// request opened on GitHub before this moment is kept out of sight.
    pub hide_created_before: Option<DateTime<Utc>>,
}

/// One pull request an agent has: found by the sync on one of its branches,
/// attached by the user, or both. A row exists while either is true.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentPr {
    /// The GitHub host.
    pub host: String,
    /// The repository, as `owner/name`, in the case GitHub reported.
    pub owner_repo: String,
    /// The pull request's number.
    pub number: u64,
    /// Its state, draft included.
    pub state: PrState,
    /// Its title.
    pub title: String,
    /// Its web address.
    pub url: String,
    /// The branch it merges from, `None` until GitHub has said.
    pub head_branch: Option<String>,
    /// The sync found it on one of the agent's branches.
    pub found: bool,
    /// The user attached it.
    pub attached: bool,
    /// The user hid it.
    pub hidden: bool,
    /// Its place in the agent's manual order, `None` until the user arranges
    /// the list with it present.
    pub manual_slot: Option<u32>,
    /// When it was opened on GitHub.
    pub gh_created_at: Option<DateTime<Utc>>,
    /// When GitHub last changed it.
    pub gh_updated_at: Option<DateTime<Utc>>,
    /// When it was closed.
    pub gh_closed_at: Option<DateTime<Utc>>,
    /// When it was merged.
    pub gh_merged_at: Option<DateTime<Utc>>,
    /// When dux first stored it.
    pub first_recorded_at: DateTime<Utc>,
    /// When GitHub last answered for it.
    pub last_refreshed_at: Option<DateTime<Utc>>,
}

impl AgentPr {
    /// A row for a pull request the sync found, first recorded at `recorded_at`.
    #[must_use]
    pub fn found(info: &PrInfo, recorded_at: DateTime<Utc>) -> Self {
        let mut row = Self {
            host: String::new(),
            owner_repo: String::new(),
            number: info.number,
            state: PrState::Open,
            title: String::new(),
            url: String::new(),
            head_branch: None,
            found: true,
            attached: false,
            hidden: false,
            manual_slot: None,
            gh_created_at: None,
            gh_updated_at: None,
            gh_closed_at: None,
            gh_merged_at: None,
            first_recorded_at: recorded_at,
            last_refreshed_at: None,
        };
        row.refresh_from(info);
        row
    }

    /// Which pull request this is.
    #[must_use]
    pub fn key(&self) -> PrKey {
        PrKey::new(self.host.clone(), self.owner_repo.clone(), self.number)
    }

    /// Whether this row is the pull request `key` names.
    #[must_use]
    pub fn is(&self, key: &PrKey) -> bool {
        self.number == key.number
            && self.host.eq_ignore_ascii_case(&key.host)
            && self.owner_repo.eq_ignore_ascii_case(&key.owner_repo)
    }

    /// Take what a fresh GitHub answer says about this pull request. What the
    /// answer leaves out (a head branch, a time) keeps the value already known.
    pub fn refresh_from(&mut self, info: &PrInfo) {
        self.host.clone_from(&info.host);
        self.owner_repo.clone_from(&info.owner_repo);
        self.number = info.number;
        // A draft flag on a merged or closed pull request means nothing.
        self.state = match info.state {
            PrState::Open if info.is_draft => PrState::Draft,
            ref other => other.clone(),
        };
        self.title.clone_from(&info.title);
        self.url.clone_from(&info.url);
        if info.head_branch.is_some() {
            self.head_branch.clone_from(&info.head_branch);
        }
        for (mine, theirs) in [
            (&mut self.gh_created_at, info.gh_created_at),
            (&mut self.gh_updated_at, info.gh_updated_at),
            (&mut self.gh_closed_at, info.gh_closed_at),
            (&mut self.gh_merged_at, info.gh_merged_at),
        ] {
            if theirs.is_some() {
                *mine = theirs;
            }
        }
    }

    /// The row as one GitHub answer.
    #[must_use]
    pub fn to_info(&self) -> PrInfo {
        PrInfo {
            number: self.number,
            state: match self.state {
                PrState::Draft => PrState::Open,
                ref other => other.clone(),
            },
            is_draft: self.state == PrState::Draft,
            title: self.title.clone(),
            host: self.host.clone(),
            owner_repo: self.owner_repo.clone(),
            url: self.url.clone(),
            head_branch: self.head_branch.clone(),
            gh_created_at: self.gh_created_at,
            gh_updated_at: self.gh_updated_at,
            gh_closed_at: self.gh_closed_at,
            gh_merged_at: self.gh_merged_at,
        }
    }

    /// The row in the shape the pull-request sync takes as what it already
    /// knows about `session_id`.
    #[must_use]
    pub fn to_stored(&self, session_id: &str) -> crate::storage::StoredPr {
        crate::storage::StoredPr {
            session_id: session_id.to_string(),
            pr_number: self.number,
            host: self.host.clone(),
            owner_repo: self.owner_repo.clone(),
            state: self.state.stored_text().to_string(),
            title: self.title.clone(),
            url: self.url.clone(),
        }
    }
}

/// A provider's name, as configured under `[providers]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderKind(String);

impl ProviderKind {
    /// A provider of that name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The provider's name.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A provider of that name; any text is accepted.
    #[expect(
        clippy::should_implement_trait,
        reason = "an infallible parse with its own fallback, which FromStr (a fallible parse) would not express"
    )]
    pub fn from_str(value: &str) -> Self {
        Self(value.to_string())
    }
}

/// A project as the running dux holds it: its config, its derived git state and its row's
/// timestamps.
#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    /// The project's unique id.
    pub id: String,
    /// The display name.
    pub name: String,
    /// The repository's path.
    pub path: String,
    /// The provider the project's config names, or `None` when it follows the global default.
    pub explicit_default_provider: Option<ProviderKind>,
    /// The provider new agents in this project use: the explicit one, else the global default.
    pub default_provider: ProviderKind,
    /// The branch new worktrees start from, when known.
    pub leading_branch: Option<String>,
    /// Whether the project's agents come back at startup, or `None` to follow the global setting.
    pub auto_reopen_agents: Option<bool>,
    /// The command run in each new agent worktree before the provider launches.
    pub startup_command: Option<String>,
    /// Variables passed to the project's agent and terminal PTYs, over the global ones.
    pub env: BTreeMap<String, String>,
    /// The branch the project's source checkout is on.
    pub current_branch: String,
    /// Whether the source checkout is on its default branch.
    pub branch_status: ProjectBranchStatus,
    /// Whether the project's path is gone from disk.
    pub path_missing: bool,
    /// When this project was first added, from the SQLite `projects` row; `None`
    /// for a project built in memory before a store row exists.
    pub created_at: Option<DateTime<Utc>>,
}

/// Whether a project's source checkout is on its default branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectBranchStatus {
    /// The checkout is on its default branch, or no other branch is known to be the default.
    Leading,
    /// The checkout is on a branch other than its default.
    NotLeading,
    /// Not yet checked.
    Unknown,
}

/// An agent session's lifecycle state, as stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    /// The agent's provider is running.
    Active,
    /// The agent is stopped and can be reconnected.
    Detached,
    /// The agent's provider exited on its own.
    Exited,
}

impl SessionStatus {
    /// The stored spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Detached => "detached",
            Self::Exited => "exited",
        }
    }

    /// Parses the stored spelling; anything unrecognized reads as `Detached`.
    #[expect(
        clippy::should_implement_trait,
        reason = "an infallible parse with its own fallback, which FromStr (a fallible parse) would not express"
    )]
    pub fn from_str(value: &str) -> Self {
        match value {
            "active" => Self::Active,
            "exited" => Self::Exited,
            _ => Self::Detached,
        }
    }
}

/// Where an agent's branch came from, and therefore whether deleting the agent
/// may delete the branch: only branches dux minted go. Recorded once at creation
/// and never updated. There is deliberately no `Default`, because a struct-update
/// literal filling in `CreatedByDux` would force-delete a user's branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchProvenance {
    /// dux created the branch for this agent, by a fresh create, a fork, or a PR
    /// arm that made the local ref itself; deleting the agent may delete it.
    CreatedByDux,
    /// The agent was attached to a branch that already existed. The branch is
    /// the user's; deleting the agent keeps it.
    AttachedExisting,
    /// The agent was adopted from a worktree that already existed, branch and
    /// all. The branch is the user's; deleting the agent keeps it.
    Adopted,
    /// A value this binary has never heard of, written by a newer dux: treated
    /// like a user's branch for every decision, since nothing is deleted on a guess.
    Unknown,
}

impl BranchProvenance {
    /// The stored spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CreatedByDux => "created",
            Self::AttachedExisting => "attached",
            Self::Adopted => "adopted",
            // Only an INSERT writes provenance, and this binary's inserts always
            // carry a known variant, so `Unknown` is never written back out.
            Self::Unknown => "unknown",
        }
    }

    /// Parse the stored text; an unrecognized value is NOT treated as created,
    /// because guessing would force-delete a branch written by a newer dux.
    /// Losing a cleanup is recoverable; losing a branch is not.
    #[expect(
        clippy::should_implement_trait,
        reason = "an infallible parse with its own fallback, which FromStr (a fallible parse) would not express"
    )]
    pub fn from_str(value: &str) -> Self {
        match value {
            "created" => Self::CreatedByDux,
            "adopted" => Self::Adopted,
            "attached" => Self::AttachedExisting,
            _ => Self::Unknown,
        }
    }

    /// Whether deleting this agent may delete its branches unasked: the answer for
    /// a caller with no dialog, and the delete checkbox's starting state.
    pub fn dux_may_delete_branch(&self) -> bool {
        matches!(self, Self::CreatedByDux)
    }

    /// Why this agent's pre-existing branch is not dux's to delete, as a sentence
    /// fragment after the branch name; every surface writes this one wording.
    pub fn kept_reason(&self) -> &'static str {
        match self {
            // Never rendered: a created-by-dux agent's branches are deleted. Answered
            // anyway so the match stays exhaustive.
            Self::CreatedByDux => "was created by dux",
            Self::AttachedExisting => "existed before this agent",
            Self::Adopted => "came with the worktree this agent adopted",
            // The only true thing this binary can say about a value it does
            // not recognize. It is enough to justify the branch surviving,
            // which is the whole job of this sentence.
            Self::Unknown => "is not a branch dux created",
        }
    }

    /// The sentence naming every branch a worktree-removing delete kept, with a
    /// per-branch reason. A drifted agent keeps two branches, so each is named for
    /// what it is; the note names `git branch -D`, since no dux surface can reach
    /// the branch afterwards.
    pub(crate) fn kept_branches_note(
        self,
        branch_name: &str,
        initial_branch: &str,
    ) -> crate::status_text::StatusText {
        let drifted = !initial_branch.is_empty() && initial_branch != branch_name;
        if drifted {
            crate::status_text![
                "Its branch ",
                q(branch_name),
                " was created inside this agent's worktree and was kept, and its branch ",
                q(initial_branch),
                format!(
                    " {} and was kept. Delete either yourself with ",
                    self.kept_reason()
                ),
                n(crate::git::branch_delete_command(branch_name)),
                " or ",
                n(crate::git::branch_delete_command(initial_branch)),
                " if you no longer need them."
            ]
        } else {
            crate::status_text![
                "Its branch ",
                q(branch_name),
                format!(
                    " {} and was kept. Delete it yourself with ",
                    self.kept_reason()
                ),
                n(crate::git::branch_delete_command(branch_name)),
                " if you no longer need it."
            ]
        }
    }
}

/// Why a worktree-removing delete left the agent's branches on disk: not dux's to
/// delete, or the user asked to keep them. Two different sentences, hence an enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchKeptReason {
    /// The branch predates the agent and nobody overrode that, so the
    /// provenance default stood. Carries the provenance so the sentence can
    /// say which kind of "predates" it was.
    NotDuxs(BranchProvenance),
    /// The person asked to keep the branch, in a delete dialog or with
    /// `--keep-branch`, even one dux created.
    UserDeclined,
}

impl BranchKeptReason {
    /// The sentence(s) naming every branch the removal kept, with its reason.
    /// See [`BranchProvenance::kept_branches_note`] for the drift rule.
    pub(crate) fn kept_branches_note(
        self,
        branch_name: &str,
        initial_branch: &str,
    ) -> crate::status_text::StatusText {
        match self {
            Self::NotDuxs(provenance) => provenance.kept_branches_note(branch_name, initial_branch),
            Self::UserDeclined => {
                let drifted = !initial_branch.is_empty() && initial_branch != branch_name;
                if drifted {
                    crate::status_text![
                        "Its branches ",
                        q(branch_name),
                        " and ",
                        q(initial_branch),
                        " were kept because you chose to keep them. Delete either \
                         yourself with ",
                        n(crate::git::branch_delete_command(branch_name)),
                        " or ",
                        n(crate::git::branch_delete_command(initial_branch)),
                        " if you no longer need them."
                    ]
                } else {
                    crate::status_text![
                        "Its branch ",
                        q(branch_name),
                        " was kept because you chose to keep it. Delete it yourself \
                         with ",
                        n(crate::git::branch_delete_command(branch_name)),
                        " if you no longer need it."
                    ]
                }
            }
        }
    }
}

/// The lifecycle of an agent's companion terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionTerminalStatus {
    /// No terminal has been started.
    NotLaunched,
    /// The terminal's shell is running.
    Running,
    /// The terminal's shell has exited.
    Exited,
}

impl CompanionTerminalStatus {
    /// Whether the shell is running.
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Which of an agent's two panes something addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionSurface {
    /// The provider's pane.
    Agent,
    /// The companion terminal's pane.
    Terminal,
}

/// Which shape an [`AgentWorkspace`] is, persisted in its own SQLite column and
/// carried on the wire, so a reader can decide how to read the row before believing
/// any git field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentWorkspaceKind {
    /// A working copy dux created and owns.
    Managed,
    /// A folder the user already had, which dux only visits.
    Folder,
    /// A git worktree of a project that the person made, which dux only visits.
    External,
}

impl AgentWorkspaceKind {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Folder => "folder",
            Self::External => "external",
        }
    }

    /// Parse the stored kind; an unrecognized value reads as managed, the safe
    /// direction: reading it as a folder would hand a path the binary cannot
    /// classify to the folder rules, where every git question answers "none".
    #[expect(
        clippy::should_implement_trait,
        reason = "an infallible parse with its own fallback, which FromStr (a fallible parse) would not express"
    )]
    pub fn from_str(value: &str) -> Self {
        match value {
            "folder" => Self::Folder,
            "external" => Self::External,
            _ => Self::Managed,
        }
    }
}

/// Everything a managed working copy carries: the project it belongs to and the
/// full git identity of the branch dux minted or attached for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedWorkspace {
    /// The project the working copy belongs to.
    pub project_id: String,
    /// The project's source checkout path, when known.
    pub project_path: Option<String>,
    /// The branch the agent's branch was created from.
    pub source_branch: String,
    /// The branch the working copy is on now.
    pub branch_name: String,
    /// The branch this agent was created on. Set once at creation and never
    /// mutated, unlike `branch_name`; surfaced so the UI can show lineage and
    /// flag drift when the two differ.
    pub initial_branch: String,
    /// Where this agent's branch came from, set once at creation; see
    /// [`BranchProvenance`].
    pub branch_provenance: BranchProvenance,
    /// The working copy's path.
    pub worktree_path: String,
}

/// Everything an agent in a project's git worktree that the person made carries:
/// the project and the branch, and no branch provenance, because dux deletes
/// neither the worktree nor its branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalWorkspace {
    /// The project the worktree belongs to.
    pub project_id: String,
    /// The project's source checkout path, when known.
    pub project_path: Option<String>,
    /// The branch the project's agents start from, recorded at attach.
    pub source_branch: String,
    /// The branch the worktree is on now.
    pub branch_name: String,
    /// The branch the worktree was on when the agent was created. Set once.
    pub initial_branch: String,
    /// The worktree's path.
    pub worktree_path: String,
}

/// The git identity a managed or an external worktree shares, for the features
/// both have; borrowed from [`AgentWorkspace::project_worktree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectWorktree<'a> {
    /// The project the worktree belongs to.
    pub project_id: &'a str,
    /// The project's source checkout path, when known.
    pub project_path: Option<&'a str>,
    /// The branch the agent's branch was created from.
    pub source_branch: &'a str,
    /// The branch the worktree is on now.
    pub branch_name: &'a str,
    /// The branch the agent was created on.
    pub initial_branch: &'a str,
    /// The worktree's path.
    pub worktree_path: &'a str,
}

/// Everything a standalone agent carries: its folder and who made it. No
/// project, no branch, no branch provenance, because there are none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderWorkspace {
    /// The directory the agent runs in. dux never moves it, whoever made it; in a
    /// folder the user chose, its hidden upload directory stays after deletion.
    pub folder_path: String,
    /// Whether the user chose the folder or dux created it, deciding whether a
    /// delete may remove it; set once at creation.
    pub origin: FolderOrigin,
}

impl FolderWorkspace {
    /// A folder the user already had.
    pub fn chosen(folder_path: impl Into<String>) -> Self {
        Self {
            folder_path: folder_path.into(),
            origin: FolderOrigin::Chosen,
        }
    }
}

/// Who made a standalone agent's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderOrigin {
    /// A folder the user already had. dux never creates, moves or removes it.
    Chosen,
    /// A folder dux created, with the identity it had then; dux removes it only
    /// while the directory at that path still holds this identity's mark.
    CreatedByDux(DirectoryIdentity),
}

impl FolderOrigin {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chosen => "chosen",
            Self::CreatedByDux(_) => "created",
        }
    }
}

/// The directory dux created: its device and inode when created, and the random
/// mark in its marker file. The mark alone decides ownership; the numbers are only
/// recorded, since a reboot or a restore changes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectoryIdentity {
    /// The device the directory is on.
    pub device: u64,
    /// The directory's inode on that device.
    pub inode: u64,
    /// The mark in the folder's marker file. `None` for a record that has no
    /// mark, whose folder dux never deletes.
    pub mark: Option<FolderMark>,
}

impl DirectoryIdentity {
    /// The device and inode numbers of the directory at `path`, read without
    /// following a symbolic link at its last component, with no mark.
    ///
    /// # Errors
    ///
    /// Fails when the path cannot be stat'd.
    pub fn of(path: &std::path::Path) -> std::io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(path)?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mark: None,
        })
    }
}

/// A random 128-bit mark, written as 32 lowercase hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderMark(pub [u8; 16]);

impl FolderMark {
    /// The mark as 32 lowercase hex digits.
    pub fn to_hex(self) -> String {
        use std::fmt::Write as _;
        self.0
            .iter()
            .fold(String::with_capacity(32), |mut out, byte| {
                let _ = write!(out, "{byte:02x}");
                out
            })
    }

    /// Read a mark written by [`Self::to_hex`]; `None` for anything else.
    pub fn from_hex(text: &str) -> Option<Self> {
        if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut bytes = [0_u8; 16];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
        }
        Some(Self(bytes))
    }
}

/// What deleting an agent may do with its folder, decided by who made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderRemovalRight<'a> {
    /// The agent runs in a managed worktree, which the worktree removal owns.
    NotAFolder,
    /// The agent runs in a worktree the person made, so dux never removes it.
    ExternalWorktree {
        /// The worktree.
        path: &'a str,
    },
    /// The user chose the folder, so dux never removes it.
    ChosenByUser {
        /// The folder.
        path: &'a str,
    },
    /// dux created the folder, so it may remove it while it is still the
    /// directory dux created.
    CreatedByDux {
        /// The folder.
        path: &'a str,
        /// The identity it had when dux created it.
        identity: DirectoryIdentity,
    },
}

/// How dux looks at an agent's directory, and which verdict lets git run there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceProbe {
    /// One stat: dux created the working copy, so only its presence can change.
    Presence,
    /// Whether the folder is a repository's top level.
    Folder,
    /// Whether the folder is a repository's top level whose git common
    /// directory is its project's: the person can remove the worktree, or put
    /// a plain folder or another repository in its place.
    ProjectRepository,
}

impl WorkspaceProbe {
    /// Whether background git reads may run in the directory under `status`: a
    /// managed working copy that is not known gone, any other folder only while
    /// it was last found a repository's top level of the right repository.
    pub fn git_may_run(self, status: crate::git::FolderRepoStatus) -> bool {
        match self {
            Self::Presence => status != crate::git::FolderRepoStatus::Missing,
            Self::Folder | Self::ProjectRepository => {
                status == crate::git::FolderRepoStatus::WorkingRepo
            }
        }
    }
}

/// Where an agent lives, and therefore what dux may do there: a working copy dux
/// created and owns, a project's worktree the person made, or a folder the user
/// already had. The shapes are exclusive by
/// construction, so no screen can read a faked empty branch for a folder. Every
/// question is a named method whose body is an exhaustive match, so a new variant
/// forces each answer to be revisited rather than silently answering "no".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentWorkspace {
    /// A working copy dux created for this agent, inside dux's managed area,
    /// on a branch dux minted, attached or adopted.
    Managed(ManagedWorkspace),
    /// A standalone agent's folder: one the user already had, or one dux
    /// created for it (see [`FolderOrigin`]).
    Folder(FolderWorkspace),
    /// A git worktree of the project that the person made, outside dux's
    /// managed area. dux never creates, moves or removes it, nor its branch.
    External(ExternalWorkspace),
}

impl AgentWorkspace {
    /// The bare kind tag, for persistence and the wire.
    pub fn kind(&self) -> AgentWorkspaceKind {
        match self {
            Self::Managed(_) => AgentWorkspaceKind::Managed,
            Self::Folder(_) => AgentWorkspaceKind::Folder,
            Self::External(_) => AgentWorkspaceKind::External,
        }
    }

    /// The directory this agent occupies: where the provider is spawned, the editor
    /// is rooted and uploads land. It is NOT a promise that git can run here.
    pub fn directory(&self) -> &str {
        match self {
            Self::Managed(managed) => managed.worktree_path.as_str(),
            Self::Folder(folder) => folder.folder_path.as_str(),
            Self::External(external) => external.worktree_path.as_str(),
        }
    }

    /// The directory as a git working copy dux owns, or `None` for the user's
    /// folder or worktree. Ask this, not [`Self::directory`], when feeding a
    /// git command.
    pub fn managed_worktree(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.worktree_path.as_str()),
            Self::Folder(_) | Self::External(_) => None,
        }
    }

    /// The git identity of a managed or an external worktree, or `None` for a
    /// standalone folder.
    pub fn project_worktree(&self) -> Option<ProjectWorktree<'_>> {
        match self {
            Self::Managed(managed) => Some(ProjectWorktree {
                project_id: managed.project_id.as_str(),
                project_path: managed.project_path.as_deref(),
                source_branch: managed.source_branch.as_str(),
                branch_name: managed.branch_name.as_str(),
                initial_branch: managed.initial_branch.as_str(),
                worktree_path: managed.worktree_path.as_str(),
            }),
            Self::External(external) => Some(ProjectWorktree {
                project_id: external.project_id.as_str(),
                project_path: external.project_path.as_deref(),
                source_branch: external.source_branch.as_str(),
                branch_name: external.branch_name.as_str(),
                initial_branch: external.initial_branch.as_str(),
                worktree_path: external.worktree_path.as_str(),
            }),
            Self::Folder(_) => None,
        }
    }

    /// The worktree the person made that this agent runs in, or `None` for a
    /// managed working copy or a standalone folder.
    pub fn persons_worktree(&self) -> Option<&str> {
        match self {
            Self::External(external) => Some(external.worktree_path.as_str()),
            Self::Managed(_) | Self::Folder(_) => None,
        }
    }

    /// The standalone agent's folder, or `None` for a managed or an external
    /// worktree.
    pub fn folder_path(&self) -> Option<&str> {
        match self {
            Self::Managed(_) | Self::External(_) => None,
            Self::Folder(folder) => Some(folder.folder_path.as_str()),
        }
    }

    /// The owning project's id, or `None` for a standalone folder.
    pub fn project_id(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.project_id.as_str()),
            Self::External(external) => Some(external.project_id.as_str()),
            // Structurally project-less: a faked empty project id would let a
            // project removal mass-delete every standalone agent.
            Self::Folder(_) => None,
        }
    }

    /// The owning project's path, or `None` for a standalone folder or when unknown.
    pub fn project_path(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => managed.project_path.as_deref(),
            Self::External(external) => external.project_path.as_deref(),
            Self::Folder(_) => None,
        }
    }

    /// The branch the working copy is on, or `None` for a standalone folder.
    pub fn branch_name(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.branch_name.as_str()),
            Self::External(external) => Some(external.branch_name.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// The branch the agent's branch was created from, or `None` for a standalone folder.
    pub fn source_branch(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.source_branch.as_str()),
            Self::External(external) => Some(external.source_branch.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// The branch the agent was created on, or `None` for a standalone folder.
    pub fn initial_branch(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.initial_branch.as_str()),
            Self::External(external) => Some(external.initial_branch.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// Where the agent's branch came from, or `None` for a standalone folder,
    /// which has no branch, and for an external worktree, whose branch is the
    /// person's whatever its history.
    pub fn branch_provenance(&self) -> Option<BranchProvenance> {
        match self {
            Self::Managed(managed) => Some(managed.branch_provenance),
            // There is no provenance to consult, which is stronger than
            // "provenance says no": the question cannot be asked.
            Self::Folder(_) | Self::External(_) => None,
        }
    }

    /// Whether the branch-identity git features exist for this agent: push, pull,
    /// fork, pull-request branch detection, the project's startup command. True
    /// for a managed and an external worktree, whose folder the engine's
    /// chokepoint still checks before git runs there. NOT the changes panel
    /// (folder-driven and answered live), NOT renaming the branch
    /// ([`Self::supports_branch_rename`]) and NOT manually attached pull requests.
    pub fn supports_branch_git(&self) -> bool {
        match self {
            Self::Managed(_) | Self::External(_) => true,
            Self::Folder(_) => false,
        }
    }

    /// How dux looks at this agent's directory before it lets git run there.
    pub fn probe(&self) -> WorkspaceProbe {
        match self {
            Self::Managed(_) => WorkspaceProbe::Presence,
            Self::Folder(_) => WorkspaceProbe::Folder,
            Self::External(_) => WorkspaceProbe::ProjectRepository,
        }
    }

    /// Whose say a push or a pull from this agent follows about where its
    /// branch goes on origin: dux's for a branch dux manages, the person's
    /// otherwise.
    pub fn remote_rule(&self) -> crate::git::RemoteRule {
        match self {
            Self::Managed(_) => crate::git::RemoteRule::Dux,
            Self::Folder(_) | Self::External(_) => crate::git::RemoteRule::Persons,
        }
    }

    /// Whether renaming the agent may rename its branch too: only a managed
    /// working copy's; an external worktree's branch is the person's.
    pub fn supports_branch_rename(&self) -> bool {
        match self {
            Self::Managed(_) => true,
            Self::Folder(_) | Self::External(_) => false,
        }
    }

    /// Whether other agents may work in this directory too: a standalone folder
    /// takes several agents, and a worktree goes with its one agent.
    pub fn takes_other_agents(&self) -> bool {
        match self {
            Self::Managed(_) | Self::External(_) => false,
            Self::Folder(_) => true,
        }
    }

    /// Whether deleting this agent may remove the directory it occupies as a
    /// worktree removal; a standalone folder is answered by `folder_removal_right`.
    pub(crate) fn deletion_may_remove_directory(&self) -> bool {
        match self {
            Self::Managed(_) => true,
            Self::Folder(_) | Self::External(_) => false,
        }
    }

    /// Whether removing this agent's directory may end the processes it
    /// started there: only a managed working copy's, the one directory dux removes.
    pub fn removal_ends_its_processes(&self) -> bool {
        match self {
            Self::Managed(_) => true,
            Self::Folder(_) | Self::External(_) => false,
        }
    }

    /// What deleting this agent may do with its folder.
    pub fn folder_removal_right(&self) -> FolderRemovalRight<'_> {
        match self {
            Self::Managed(_) => FolderRemovalRight::NotAFolder,
            Self::External(external) => FolderRemovalRight::ExternalWorktree {
                path: external.worktree_path.as_str(),
            },
            Self::Folder(folder) => match folder.origin {
                FolderOrigin::Chosen => FolderRemovalRight::ChosenByUser {
                    path: folder.folder_path.as_str(),
                },
                FolderOrigin::CreatedByDux(identity) => FolderRemovalRight::CreatedByDux {
                    path: folder.folder_path.as_str(),
                    identity,
                },
            },
        }
    }

    /// Whether dux created this agent's folder. False for a managed worktree
    /// and for a folder the user chose.
    pub fn folder_created_by_dux(&self) -> bool {
        match self.folder_removal_right() {
            FolderRemovalRight::CreatedByDux { .. } => true,
            FolderRemovalRight::NotAFolder
            | FolderRemovalRight::ExternalWorktree { .. }
            | FolderRemovalRight::ChosenByUser { .. } => false,
        }
    }

    /// Whether deleting this agent may delete a branch: the provenance's answer
    /// for a managed working copy, false for a folder, which has no branch, and
    /// false for an external worktree, whose branch is the person's.
    pub fn dux_may_delete_branch(&self) -> bool {
        match self {
            Self::Managed(managed) => managed.branch_provenance.dux_may_delete_branch(),
            Self::Folder(_) | Self::External(_) => false,
        }
    }

    /// Record the branch the worktree is on now, answering whether there was a
    /// branch to record: false for a standalone folder, which is left as it was.
    pub fn set_branch_name(&mut self, branch_name: &str) -> bool {
        let current = match self {
            Self::Managed(managed) => &mut managed.branch_name,
            Self::External(external) => &mut external.branch_name,
            Self::Folder(_) => return false,
        };
        branch_name.clone_into(current);
        true
    }

    /// The managed payload, for the few sites that legitimately need several
    /// git fields at once and have already established the agent is managed.
    pub fn as_managed(&self) -> Option<&ManagedWorkspace> {
        match self {
            Self::Managed(managed) => Some(managed),
            Self::Folder(_) | Self::External(_) => None,
        }
    }

    /// Mutable managed payload, for the branch-sync poller and the rename path,
    /// which are the only writers of a branch name after creation.
    pub fn as_managed_mut(&mut self) -> Option<&mut ManagedWorkspace> {
        match self {
            Self::Managed(managed) => Some(managed),
            Self::Folder(_) | Self::External(_) => None,
        }
    }
}

/// An agent: its provider, its workspace, and the state dux keeps about it.
#[derive(Clone, Debug)]
pub struct AgentSession {
    /// The session's unique id.
    pub id: String,
    /// The id of this agent's session-slot tab, a pointer into `agent_tabs` and a
    /// generated tab id, never the session id. Read it through `slot_tab_id()`,
    /// so slot-ness stays one question with one answer.
    pub slot_tab_id: String,
    /// The provider the session-slot tab runs.
    pub provider: ProviderKind,
    /// Where this agent lives and what dux may do there. See [`AgentWorkspace`].
    pub workspace: AgentWorkspace,
    /// The display name the user gave the agent, if any.
    pub title: Option<String>,
    /// The providers that have run in this session, by name.
    pub started_providers: Vec<String>,
    /// Whether the agent should be running, so startup auto-reopen brings it back.
    pub desired_running: bool,
    /// Whether startup auto-reopen is allowed for this agent.
    pub auto_reopen_enabled: bool,
    /// The session's lifecycle state.
    pub status: SessionStatus,
    /// When the agent was created.
    pub created_at: DateTime<Utc>,
    /// When the session row last changed.
    pub updated_at: DateTime<Utc>,
    /// The tab id last focused on this agent, restored when switching back; `None`
    /// records no memory, and a stale or slot value resolves to the slot tab. Kept
    /// in SQLite, outside `upsert_session`'s hot path so churn cannot clobber it.
    pub last_focused_tab: Option<String>,
}

impl AgentSession {
    /// Where this agent runs; not a promise that git can run there. See
    /// [`AgentWorkspace::directory`].
    pub fn directory(&self) -> &str {
        self.workspace.directory()
    }

    /// The agent's directory as a git working copy dux owns, or `None` for a
    /// standalone agent's folder. See [`AgentWorkspace::managed_worktree`].
    pub fn managed_worktree(&self) -> Option<&str> {
        self.workspace.managed_worktree()
    }

    /// The standalone folder's path, or `None` for a managed working copy.
    pub fn folder_path(&self) -> Option<&str> {
        self.workspace.folder_path()
    }

    /// The owning project's id, or `None` for a standalone agent.
    pub fn project_id(&self) -> Option<&str> {
        self.workspace.project_id()
    }

    /// The owning project's path, or `None` for a standalone agent or when unknown.
    pub fn project_path(&self) -> Option<&str> {
        self.workspace.project_path()
    }

    /// The branch the agent's working copy is on, or `None` for a standalone agent.
    pub fn branch_name(&self) -> Option<&str> {
        self.workspace.branch_name()
    }

    /// The branch the agent's branch was created from, or `None` for a standalone agent.
    pub fn source_branch(&self) -> Option<&str> {
        self.workspace.source_branch()
    }

    /// The branch the agent was created on, or `None` for a standalone agent.
    pub fn initial_branch(&self) -> Option<&str> {
        self.workspace.initial_branch()
    }

    /// Where the agent's branch came from, or `None` for a standalone agent.
    pub fn branch_provenance(&self) -> Option<BranchProvenance> {
        self.workspace.branch_provenance()
    }

    /// Whether the branch-identity git features exist for this agent. See
    /// [`AgentWorkspace::supports_branch_git`].
    pub fn supports_branch_git(&self) -> bool {
        self.workspace.supports_branch_git()
    }

    /// When the branch this agent is on was born, if dux minted it: the agent's
    /// creation, under the name it was born with or the one a rename gave it.
    /// `None` for a pre-existing branch, a drift onto another, or a folder agent.
    pub(crate) fn branch_minted_at(&self, renamed_to: Option<&str>) -> Option<DateTime<Utc>> {
        let managed = self.workspace.as_managed()?;
        let minted_here = match managed.branch_provenance {
            BranchProvenance::CreatedByDux => true,
            BranchProvenance::AttachedExisting
            | BranchProvenance::Adopted
            | BranchProvenance::Unknown => false,
        };
        let still_on_it = managed.branch_name == managed.initial_branch
            || renamed_to == Some(managed.branch_name.as_str());
        (minted_here && still_on_it).then_some(self.created_at)
    }

    /// The name to show: the durable title when there is one, else the branch, or
    /// the folder's name for a standalone agent. Clearing a standalone title is
    /// allowed because this fallback keeps it named.
    pub fn display_label(&self) -> String {
        if let Some(title) = self.title.clone() {
            return title;
        }
        match &self.workspace {
            AgentWorkspace::Managed(managed) => managed.branch_name.clone(),
            AgentWorkspace::External(external) => external.branch_name.clone(),
            AgentWorkspace::Folder(folder) => crate::git::standalone_agent_name_from_folder(
                std::path::Path::new(&folder.folder_path),
            ),
        }
    }

    /// Whether `provider` has run in this session.
    pub fn has_started_provider(&self, provider: &ProviderKind) -> bool {
        self.started_providers
            .iter()
            .any(|started| started == provider.as_str())
    }

    pub(crate) fn mark_provider_started(&mut self, provider: &ProviderKind) -> bool {
        if self.has_started_provider(provider) {
            return false;
        }
        self.started_providers.push(provider.as_str().to_string());
        true
    }

    /// The id of this agent's session-slot tab, its first tab. Closing that tab
    /// hands the slot to the leftmost other tab, and an agent's only tab cannot be
    /// closed. A stored pointer into `agent_tabs`, never the session id, so every
    /// slot-ness decision comes here rather than comparing a tab id with `self.id`.
    pub fn slot_tab_id(&self) -> &TabIdRef {
        TabIdRef::new(&self.slot_tab_id)
    }

    /// Whether `tab_id` names this agent's session-slot tab. See
    /// [`AgentSession::slot_tab_id`].
    pub fn is_slot_tab(&self, tab_id: &TabIdRef) -> bool {
        self.slot_tab_id() == tab_id
    }

    /// Resolve the tab to focus: the remembered tab when it is a real, still-open
    /// extra tab, else the session-slot tab. `None`, the slot's own id and a
    /// closed or foreign id all resolve to the slot.
    pub fn resolved_focused_tab<'a>(
        &'a self,
        live_extra_tab_ids: impl IntoIterator<Item = &'a TabIdRef>,
    ) -> &'a TabIdRef {
        match self.last_focused_tab.as_deref().map(TabIdRef::new) {
            Some(id)
                if !self.is_slot_tab(id) && live_extra_tab_ids.into_iter().any(|t| t == id) =>
            {
                id
            }
            _ => self.slot_tab_id(),
        }
    }
}

/// A persisted provider tab belonging to an agent session; every tab, the first
/// included, is one. Which occupies the session slot is the session's `slot_tab_id`
/// pointer, and `sort_order` orders the extras in the user's own order.
#[derive(Clone, Debug)]
pub struct AgentTab {
    /// The tab's unique id.
    pub id: String,
    /// The agent session the tab belongs to.
    pub session_id: String,
    /// The provider the tab runs.
    pub provider: ProviderKind,
    /// The tab's position in the agent's strip, ascending: a reorder rewrites all
    /// of them, so the slot tab can hold any of them.
    pub sort_order: i64,
    /// When the tab was created.
    pub created_at: DateTime<Utc>,
}

/// The one comparator for tab order on every surface: `sort_order`, then
/// `created_at`, then the id, so the engine's `HashMap` iteration order cannot make
/// the TUI strip, the web strip and the promotion successor disagree.
pub(crate) fn tab_display_order(a: &AgentTab, b: &AgentTab) -> std::cmp::Ordering {
    a.sort_order
        .cmp(&b.sort_order)
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
}

/// Where the slot tab sits among `extras`, already in [`tab_display_order`]: a tie
/// goes to the slot tab, and both the engine and the wire place it through this.
pub(crate) fn slot_tab_index<T: std::borrow::Borrow<AgentTab>>(
    extras: &[T],
    slot_position: i64,
) -> usize {
    extras.partition_point(|t| t.borrow().sort_order < slot_position)
}

/// One changed path in a working copy, as git status and numstat report it.
#[derive(Clone, Debug)]
pub struct ChangedFile {
    /// The git status code.
    pub status: String,
    /// The path, relative to the working copy.
    pub path: String,
    /// Lines added.
    pub additions: usize,
    /// Lines removed.
    pub deletions: usize,
    /// True for a file git itself calls binary, which therefore has no line
    /// counts. Deliberately not the same fact as `diff_excluded`: both arrive from
    /// `--numstat` as `-\t-`, and calling a text file binary is a lie.
    pub binary: bool,
    /// True for a file a `.gitattributes` marks `-diff`: git will not count its
    /// lines, but the file is text and the diff viewer opens it normally. Never
    /// true with `binary`, so the content is sniffed before a row claims it.
    pub diff_excluded: bool,
    /// Where a rename or copy came from, for the surfaces that have to know
    /// which OTHER directory also changed. None for every other status.
    pub renamed_from: Option<String>,
    /// Whether this row is one file or a whole folder folded into one row.
    pub kind: ChangedFileKind,
    /// True when the on-disk entry name is not valid UTF-8 and is shown lossily.
    pub non_utf8_name: bool,
}

/// What one changed-files row stands for. A folder is folded the way `git status`
/// folds one by default: a directory with nothing tracked inside it is one row, and
/// its `path` is the directory itself with no trailing slash, so git verbs act on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ChangedFileKind {
    /// One file (or one symlink, or one submodule entry git tracks).
    #[default]
    File,
    /// A symbolic link inside a plain folder, listed without following its target.
    Symlink,
    /// A folder standing for every file inside it: on the unstaged side, a directory
    /// with nothing tracked inside it, exactly what `git status` reports; on the
    /// staged side, one HEAD lacks whose every staged entry is newly added.
    Directory(FolderContents),
    /// A folder of a plain (non-repository) directory, shown folded without reading
    /// inside it until opened; its count is unknown until opened.
    LazyDirectory {
        /// A cheap stat fingerprint of the directory entry itself so adding or
        /// removing a child inside an open folder is noticed without recursing.
        fingerprint: Option<u64>,
    },
    /// An untracked directory holding a repository of its own, which git does not
    /// look inside, so there is no count and nothing to expand.
    NestedRepository,
    /// An untracked directory that is a linked worktree of this same repository: git
    /// reports it like a repository, but its history lives elsewhere, so dux leaves
    /// removing it to the worktree manager.
    LinkedWorktree,
}

/// What a folded folder holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderContents {
    /// How many files are inside, at any depth. Files only: a repository of
    /// its own inside the folder is counted in `nested_repositories` instead.
    pub file_count: usize,
    /// How many repositories of their own sit inside, which git does not look
    /// into. Deleting the folder keeps them, so the dialogs have to say so.
    pub nested_repositories: usize,
    /// How many linked worktrees of this same repository sit inside: counted apart,
    /// since deleting or staging the folder keeps them out.
    pub linked_worktrees: usize,
    /// A cheap fingerprint of the files inside (paths, sizes, mtimes, hashed) so an
    /// edit is noticed, which the count alone cannot do. `None` when the folder
    /// exceeds the listing's stat budget, and taken from the index when staged.
    pub fingerprint: Option<u64>,
    /// Staged side only: how many repositories of their own were left untracked,
    /// because staging a folder leaves them out; zero on the untracked side.
    pub repositories_not_staged: usize,
    /// Staged side only: the same, for worktrees of this repository.
    pub worktrees_not_staged: usize,
    /// The bare repositories inside the folder (the folder itself when it is one),
    /// as worktree-relative paths. git counts their contents as ordinary files, so
    /// a folder delete keeps them and the dialogs name them.
    pub bare_repositories: Vec<String>,
    /// How many of `file_count` sit inside those bare repositories, which a
    /// folder delete leaves: it deletes the rest.
    pub files_in_bare_repositories: usize,
    /// The repositories of their own and worktrees of this repository inside the
    /// folder, as worktree-relative paths, so a surface leaves them alone.
    pub repositories_inside: Vec<String>,
}

impl FolderContents {
    /// How many of the folder's files a delete removes: all but those inside
    /// bare repositories.
    pub fn deletable_files(&self) -> usize {
        self.file_count
            .saturating_sub(self.files_in_bare_repositories)
    }
}

impl ChangedFileKind {
    /// A folder of `file_count` files with nothing else known about it.
    pub fn directory(file_count: usize) -> Self {
        Self::Directory(FolderContents {
            file_count,
            ..FolderContents::default()
        })
    }
}

impl ChangedFile {
    /// A row with no line counts, not binary, diffable, and not a rename: the
    /// shape every listing row starts from.
    pub(crate) fn new(status: String, path: String, kind: ChangedFileKind) -> Self {
        Self {
            status,
            path,
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind,
            non_utf8_name: false,
        }
    }

    /// True for a row that stands for a folder rather than one file.
    pub fn is_folder(&self) -> bool {
        match self.kind {
            ChangedFileKind::File | ChangedFileKind::Symlink => false,
            ChangedFileKind::Directory { .. }
            | ChangedFileKind::LazyDirectory { .. }
            | ChangedFileKind::NestedRepository
            | ChangedFileKind::LinkedWorktree => true,
        }
    }

    /// True for a folder row whose contents can be listed underneath it.
    pub fn is_expandable(&self) -> bool {
        match self.kind {
            ChangedFileKind::Directory { .. } | ChangedFileKind::LazyDirectory { .. } => true,
            ChangedFileKind::File
            | ChangedFileKind::Symlink
            | ChangedFileKind::NestedRepository
            | ChangedFileKind::LinkedWorktree => false,
        }
    }

    /// How many files this row stands for, which is what every total counts:
    /// a folded folder of thirty thousand files is thirty thousand changed
    /// files, not one. A nested repository is one entry, since dux does not
    /// look inside it.
    pub fn file_count(&self) -> usize {
        match self.kind {
            ChangedFileKind::File
            | ChangedFileKind::Symlink
            | ChangedFileKind::LazyDirectory { .. }
            | ChangedFileKind::NestedRepository
            | ChangedFileKind::LinkedWorktree => 1,
            ChangedFileKind::Directory(ref contents) => contents.file_count,
        }
    }

    /// What a folded folder holds, `None` for any other row.
    pub fn folder_contents(&self) -> Option<&FolderContents> {
        match &self.kind {
            ChangedFileKind::Directory(contents) => Some(contents),
            ChangedFileKind::File
            | ChangedFileKind::Symlink
            | ChangedFileKind::LazyDirectory { .. }
            | ChangedFileKind::NestedRepository
            | ChangedFileKind::LinkedWorktree => None,
        }
    }
}

/// The number of changed files a list stands for, folded folders counted by
/// what is inside them.
pub fn total_file_count(files: &[ChangedFile]) -> usize {
    files.iter().map(ChangedFile::file_count).sum()
}

/// The row that answers for `path`: the row with that path, or the folded folder it
/// sits inside, which is how an action on an expanded file is validated. "Inside"
/// is decided on plain path text, so `..` cannot climb out of a folder row.
pub fn listing_row_for<'a>(files: &'a [ChangedFile], path: &str) -> Option<&'a ChangedFile> {
    if let Some(exact) = files.iter().find(|file| file.path == path) {
        return Some(exact);
    }
    if !is_plain_relative_path(path) {
        return None;
    }
    files.iter().find(|file| {
        file.is_expandable()
            && path
                .strip_prefix(file.path.as_str())
                .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1)
    })
}

/// True when `path` is a relative path in its simplest spelling: not empty, not
/// starting with `/`, and every `/`-separated component a real name (none empty,
/// none `.` or `..`), which is the form git prints and text can compare.
pub fn is_lexically_normal_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

/// [`is_lexically_normal_path`], and no backslash anywhere. A backslash is an
/// ordinary name character here, but a name that reads like a Windows traversal is
/// answered through the folder row rather than on its own.
pub(crate) fn is_plain_relative_path(path: &str) -> bool {
    is_lexically_normal_path(path) && !path.contains('\\')
}

/// `n` with a comma between every group of three digits, the form a folder
/// row's file count is written in (`28,747 files`).
pub fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `count` and its noun, singular or plural, the count grouped by thousands.
pub fn count_words(count: usize, one: &str, many: &str) -> String {
    let noun = if count == 1 { one } else { many };
    format!("{} {noun}", group_thousands(count))
}

/// The words a folder row's count is written in, or `None` for an ordinary file
/// row, which carries line counts instead.
pub fn folder_count_label(file: &ChangedFile) -> Option<String> {
    match &file.kind {
        ChangedFileKind::File
        | ChangedFileKind::Symlink
        | ChangedFileKind::LazyDirectory { .. } => None,
        ChangedFileKind::Directory(contents) => Some(folder_contents_words(contents)),
        ChangedFileKind::NestedRepository => Some("nested repository".to_string()),
        ChangedFileKind::LinkedWorktree => Some("worktree of this repository".to_string()),
    }
}

/// A folder's contents in words, with a staged folder's left-out repositories
/// after a middle dot: "5 files · 1 nested repository not staged".
pub(crate) fn folder_contents_words(contents: &FolderContents) -> String {
    let mut words = folder_held_words(contents);
    let mut not_staged = Vec::new();
    if contents.repositories_not_staged > 0 {
        not_staged.push(count_words(
            contents.repositories_not_staged,
            "nested repository",
            "nested repositories",
        ));
    }
    if contents.worktrees_not_staged > 0 {
        not_staged.push(count_words(
            contents.worktrees_not_staged,
            "worktree of this repository",
            "worktrees of this repository",
        ));
    }
    if !not_staged.is_empty() {
        let _ = write!(words, " \u{b7} {} not staged", join_words(&not_staged));
    }
    words
}

fn folder_held_words(contents: &FolderContents) -> String {
    let mut parts = Vec::new();
    let others = contents.nested_repositories + contents.linked_worktrees;
    if contents.file_count > 0 || others == 0 {
        parts.push(count_words(contents.file_count, "file", "files"));
    }
    if contents.nested_repositories > 0 {
        parts.push(count_words(
            contents.nested_repositories,
            "nested repository",
            "nested repositories",
        ));
    }
    if contents.linked_worktrees > 0 {
        parts.push(count_words(
            contents.linked_worktrees,
            "worktree of this repository",
            "worktrees of this repository",
        ));
    }
    join_words(&parts)
}

/// `a`, `a and b`, `a, b and c`.
pub fn join_words(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [only] => only.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

/// Who a companion terminal belongs to: an agent session, a project, or nothing
/// (a standalone terminal). Ownership never changes after spawn, and every ownership
/// question is a named method whose body is an exhaustive match. There is no bare-id
/// accessor: `Standalone` carries no id, so a consumer must say what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalOwner {
    /// Owned by an agent session; the payload is the session id.
    Session(String),
    /// Owned by a project; the payload is the project id.
    Project(String),
    /// Owned by nothing: a standalone terminal in the user's home directory. No
    /// payload, since there is no owner; the row names it by its directory.
    Standalone,
}

/// A terminal address in the route space: the owner id baked into a nested path, or
/// the un-nested standalone address. Paired with [`TerminalOwner::is_at_route`], so
/// an attach or delete is decided by an exhaustive match over both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalRoute<'a> {
    /// The session-nested address; the payload is the `:id` from the path.
    Session(&'a str),
    /// The project-nested address; the payload is the `:id` from the path.
    Project(&'a str),
    /// The un-nested address, which carries no owner id at all.
    Standalone,
}

/// A borrowed view of a [`TerminalOwner`] for consumers that only need to name the
/// owner (rendering a row, projecting the wire shape) and must not clone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalOwnerRef<'a> {
    /// A terminal owned by the agent session with this id.
    Session(&'a str),
    /// A terminal owned by the project with this id.
    Project(&'a str),
    /// A terminal that belongs to nothing.
    Standalone,
}

impl TerminalOwner {
    /// Route membership: is this terminal reachable at `route`? A session-owned
    /// terminal is a 404 on a project address and vice versa, and an id matching the
    /// wrong kind never resolves. The match has no wildcard arm, so a new kind fails
    /// to compile here.
    pub fn is_at_route(&self, route: TerminalRoute<'_>) -> bool {
        match (self, route) {
            (Self::Session(owner), TerminalRoute::Session(id))
            | (Self::Project(owner), TerminalRoute::Project(id)) => owner == id,
            // A standalone terminal lives at the un-nested address only, and no
            // owned terminal may be served from it, which would bypass the rejections.
            (Self::Standalone, TerminalRoute::Standalone) => true,
            (Self::Session(_), TerminalRoute::Project(_) | TerminalRoute::Standalone)
            | (Self::Project(_), TerminalRoute::Session(_) | TerminalRoute::Standalone)
            | (Self::Standalone, TerminalRoute::Session(_) | TerminalRoute::Project(_)) => false,
        }
    }

    /// Teardown: does deleting agent session `session_id` close this terminal?
    /// Deleting an agent tears down the terminals in its worktree; detaching it
    /// closes none, and a standalone terminal ends only when the user closes it.
    pub fn closed_by_session_delete(&self, session_id: &str) -> bool {
        match self {
            Self::Session(owner) => owner == session_id,
            Self::Project(_) | Self::Standalone => false,
        }
    }

    /// Teardown: does removing project `project_id` close this terminal? A project
    /// removal closes the terminals opened at its repo root; a session-owned one
    /// answers false, since each agent's own delete closes them.
    pub(crate) fn closed_by_project_removal(&self, project_id: &str) -> bool {
        match self {
            Self::Project(owner) => owner == project_id,
            Self::Session(_) | Self::Standalone => false,
        }
    }

    /// Placement: does a terminal of this owner get a row of its own in the agents
    /// list? A project or standalone terminal does; an agent's never does.
    pub fn is_list_row(&self) -> bool {
        match self {
            Self::Session(_) => false,
            Self::Project(_) | Self::Standalone => true,
        }
    }

    /// Presentation: borrow the owner for naming/projection. Exhaustive, so a
    /// new kind must decide how it is presented before this compiles.
    pub fn as_ref(&self) -> TerminalOwnerRef<'_> {
        match self {
            Self::Session(id) => TerminalOwnerRef::Session(id),
            Self::Project(id) => TerminalOwnerRef::Project(id),
            Self::Standalone => TerminalOwnerRef::Standalone,
        }
    }
}

#[cfg(test)]
mod terminal_owner_tests {
    use super::{TerminalOwner, TerminalOwnerRef, TerminalRoute};

    #[test]
    fn session_terminal_is_only_at_its_own_session_route() {
        let owner = TerminalOwner::Session("s1".to_string());
        assert!(owner.is_at_route(TerminalRoute::Session("s1")));
        assert!(!owner.is_at_route(TerminalRoute::Session("s2")));
        // A session-owned terminal is never reachable at a project address,
        // even when the ids happen to collide.
        assert!(!owner.is_at_route(TerminalRoute::Project("s1")));
    }

    #[test]
    fn project_terminal_is_only_at_its_own_project_route() {
        let owner = TerminalOwner::Project("p1".to_string());
        assert!(owner.is_at_route(TerminalRoute::Project("p1")));
        assert!(!owner.is_at_route(TerminalRoute::Project("p2")));
        assert!(!owner.is_at_route(TerminalRoute::Session("p1")));
    }

    #[test]
    fn teardown_only_follows_the_matching_owner() {
        let session = TerminalOwner::Session("s1".to_string());
        let project = TerminalOwner::Project("p1".to_string());
        assert!(session.closed_by_session_delete("s1"));
        assert!(!session.closed_by_session_delete("s2"));
        assert!(!session.closed_by_project_removal("p1"));
        assert!(project.closed_by_project_removal("p1"));
        assert!(!project.closed_by_project_removal("p2"));
        assert!(!project.closed_by_session_delete("s1"));
    }

    #[test]
    fn standalone_terminal_is_only_at_the_un_nested_route() {
        let owner = TerminalOwner::Standalone;
        assert!(owner.is_at_route(TerminalRoute::Standalone));
        assert!(!owner.is_at_route(TerminalRoute::Session("s1")));
        assert!(!owner.is_at_route(TerminalRoute::Project("p1")));
    }

    #[test]
    fn an_owned_terminal_is_never_at_the_un_nested_route() {
        assert!(!TerminalOwner::Session("s1".to_string()).is_at_route(TerminalRoute::Standalone));
        assert!(!TerminalOwner::Project("p1".to_string()).is_at_route(TerminalRoute::Standalone));
    }

    #[test]
    fn nothing_closes_a_standalone_terminal() {
        // The user closes it, or dux shuts down. Deleting an agent and removing
        // a project both close their OWN terminals and leave this one alone.
        let owner = TerminalOwner::Standalone;
        assert!(!owner.closed_by_session_delete("s1"));
        assert!(!owner.closed_by_project_removal("p1"));
    }

    #[test]
    fn as_ref_borrows_the_owner_id() {
        assert_eq!(
            TerminalOwner::Session("s1".to_string()).as_ref(),
            TerminalOwnerRef::Session("s1")
        );
        assert_eq!(
            TerminalOwner::Project("p1".to_string()).as_ref(),
            TerminalOwnerRef::Project("p1")
        );
        assert_eq!(
            TerminalOwner::Standalone.as_ref(),
            TerminalOwnerRef::Standalone
        );
    }
}

/// A running terminal: its owner, its display label and its PTY.
#[derive(Debug)]
pub struct CompanionTerminal {
    /// What the terminal belongs to; it never changes after spawn.
    pub owner: TerminalOwner,
    /// The terminal's display label.
    pub label: String,
    /// The program running in the foreground, when one is.
    pub foreground_cmd: Option<String>,
    /// The terminal's PTY.
    pub client: PtyClient,
    /// The terminal's manual display position among list terminals, ascending,
    /// stamped at spawn from a monotonic counter and rewritten only by an explicit
    /// reorder. RUNTIME ONLY: terminals have no SQLite row, so it resets on restart.
    pub sort_order: u64,
    /// Wall-clock spawn time, immutable after spawn; the same type as
    /// [`AgentSession::created_at`], so both surfaces compute one "recently created"
    /// order over terminals and agents. RUNTIME ONLY, like the terminal itself.
    pub created_at: DateTime<Utc>,
}

/// A row of the agents list made of project or standalone terminals: one or more
/// shells shown as the row's tabs, all with the row's owner. RUNTIME ONLY, like its
/// terminals. The row outlives any of its tabs, so its id and place stay put.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRow {
    /// Who every tab of the row belongs to: a project or nothing.
    pub owner: TerminalOwner,
    /// The row's terminals by id, in tab order; the first names the row, and it is
    /// never empty while the row is in [`TerminalRows`].
    pub tabs: Vec<String>,
    /// The row's manual position among rows sharing a `list_after` anchor,
    /// ascending; stamped at open and rewritten only by the global reorder.
    pub sort_order: u64,
    /// The row's manual place in the agents list: right after this agent, first when
    /// `None`. Runtime only, so the stored agent order never names a terminal.
    pub list_after: Option<String>,
}

/// Every [`TerminalRow`] that is open, by row id (`trow-N`, from a counter of
/// its own so a row id is never a terminal id).
#[derive(Debug, Default)]
pub struct TerminalRows {
    counter: u64,
    rows: std::collections::HashMap<String, TerminalRow>,
}

impl TerminalRows {
    /// Open a new row whose only tab is `terminal_id`, returning its id.
    pub fn open(
        &mut self,
        owner: TerminalOwner,
        terminal_id: &str,
        sort_order: u64,
        list_after: Option<String>,
    ) -> String {
        self.counter += 1;
        let id = format!("trow-{}", self.counter);
        self.rows.insert(
            id.clone(),
            TerminalRow {
                owner,
                tabs: vec![terminal_id.to_string()],
                sort_order,
                list_after,
            },
        );
        id
    }

    /// Open a new row whose only tab is `terminal_id` as the first row of the
    /// list, every open row keeping its order behind it; returns its id.
    pub fn open_first(&mut self, owner: TerminalOwner, terminal_id: &str) -> String {
        for row in self.rows.values_mut() {
            row.sort_order += 1;
        }
        self.open(owner, terminal_id, 0, None)
    }

    /// A `sort_order` that puts a row after every open row, and no smaller
    /// than `at_least`.
    pub fn sort_order_after_all(&self, at_least: u64) -> u64 {
        self.rows
            .values()
            .map(|row| row.sort_order + 1)
            .fold(at_least, u64::max)
    }

    /// Agent `agent_id` became the first agent: the rows that stood above
    /// every agent now sit right after it, in the order they had.
    pub fn below_new_first_agent(&mut self, agent_id: &str) {
        for row in self.rows.values_mut() {
            if row.list_after.is_none() {
                row.list_after = Some(agent_id.to_string());
            }
        }
    }

    /// Agent `gone` left the list: the rows that sat after it move after
    /// `above`, the agent before it (`None` for the top), behind the rows
    /// already there and in the order they had.
    pub fn agent_gone(&mut self, gone: &str, above: Option<&str>) {
        let mut moving: Vec<(u64, String)> = self
            .rows
            .iter()
            .filter(|(_, row)| row.list_after.as_deref() == Some(gone))
            .map(|(id, row)| (row.sort_order, id.clone()))
            .collect();
        moving.sort();
        let mut next = self.sort_order_after_all(0);
        for (_, id) in moving {
            if let Some(row) = self.rows.get_mut(&id) {
                row.list_after = above.map(str::to_string);
                row.sort_order = next;
                next += 1;
            }
        }
    }

    /// The row with id `row_id`.
    pub fn get(&self, row_id: &str) -> Option<&TerminalRow> {
        self.rows.get(row_id)
    }

    /// The row with id `row_id`, to change.
    pub fn get_mut(&mut self, row_id: &str) -> Option<&mut TerminalRow> {
        self.rows.get_mut(row_id)
    }

    /// The id of the row `terminal_id` is a tab of, with the row.
    pub fn row_of(&self, terminal_id: &str) -> Option<(&str, &TerminalRow)> {
        self.rows
            .iter()
            .find(|(_, row)| row.tabs.iter().any(|tab| tab == terminal_id))
            .map(|(id, row)| (id.as_str(), row))
    }

    /// Every open row, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &TerminalRow)> {
        self.rows.iter()
    }

    /// Every open row, to change.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&String, &mut TerminalRow)> {
        self.rows.iter_mut()
    }

    /// `terminal_id` is gone: take it out of its row, and end the row when it
    /// was the row's last tab.
    pub fn leave(&mut self, terminal_id: &str) {
        for row in self.rows.values_mut() {
            row.tabs.retain(|tab| tab != terminal_id);
        }
        self.rows.retain(|_, row| !row.tabs.is_empty());
    }
}

#[cfg(test)]
mod changed_file_kind_tests {
    use super::*;

    fn row(path: &str, kind: ChangedFileKind) -> ChangedFile {
        ChangedFile {
            status: "?".to_string(),
            path: path.to_string(),
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind,
            non_utf8_name: false,
        }
    }

    #[test]
    fn totals_count_the_files_inside_a_folded_folder() {
        let files = vec![
            row("notes.md", ChangedFileKind::File),
            row("node_modules", ChangedFileKind::directory(28_747)),
            row("vendor/other", ChangedFileKind::NestedRepository),
        ];
        assert_eq!(total_file_count(&files), 1 + 28_747 + 1);
    }

    #[test]
    fn a_file_inside_a_folded_folder_is_answered_for_by_the_folder() {
        let files = vec![
            row("node_modules", ChangedFileKind::directory(2)),
            row("node", ChangedFileKind::File),
        ];
        let found = listing_row_for(&files, "node_modules/pkg/index.js").map(|f| f.path.as_str());
        assert_eq!(found, Some("node_modules"));
        assert_eq!(
            listing_row_for(&files, "node").map(|f| f.path.as_str()),
            Some("node")
        );
        // A sibling that merely shares the prefix is not inside the folder.
        assert!(listing_row_for(&files, "node_modules2/x.js").is_none());
        assert!(listing_row_for(&files, "node_modules/").is_none());
    }

    #[test]
    fn a_nested_repository_answers_for_nothing_inside_it() {
        let files = vec![row("vendor/lib", ChangedFileKind::NestedRepository)];
        assert!(listing_row_for(&files, "vendor/lib/src/main.rs").is_none());
        assert!(listing_row_for(&files, "vendor/lib").is_some());
    }

    #[test]
    fn counts_are_grouped_by_thousands() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1_000), "1,000");
        assert_eq!(group_thousands(28_747), "28,747");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn a_folder_row_names_its_count_in_words() {
        let one = row("a", ChangedFileKind::directory(1));
        let many = row("b", ChangedFileKind::directory(28_747));
        let nested = row("c", ChangedFileKind::NestedRepository);
        let file = row("d", ChangedFileKind::File);
        assert_eq!(folder_count_label(&one).as_deref(), Some("1 file"));
        assert_eq!(folder_count_label(&many).as_deref(), Some("28,747 files"));
        assert_eq!(
            folder_count_label(&nested).as_deref(),
            Some("nested repository")
        );
        assert_eq!(folder_count_label(&file), None);
        let mixed = row(
            "e",
            ChangedFileKind::Directory(FolderContents {
                file_count: 3,
                nested_repositories: 1,
                ..Default::default()
            }),
        );
        assert_eq!(
            folder_count_label(&mixed).as_deref(),
            Some("3 files and 1 nested repository")
        );
        let only_nested = row(
            "f",
            ChangedFileKind::Directory(FolderContents {
                file_count: 0,
                nested_repositories: 2,
                ..Default::default()
            }),
        );
        assert_eq!(
            folder_count_label(&only_nested).as_deref(),
            Some("2 nested repositories")
        );
        let staged = |repositories_not_staged, worktrees_not_staged| {
            row(
                "g",
                ChangedFileKind::Directory(FolderContents {
                    file_count: 5,
                    repositories_not_staged,
                    worktrees_not_staged,
                    ..Default::default()
                }),
            )
        };
        assert_eq!(
            folder_count_label(&staged(1, 0)).as_deref(),
            Some("5 files \u{b7} 1 nested repository not staged")
        );
        assert_eq!(
            folder_count_label(&staged(0, 2)).as_deref(),
            Some("5 files \u{b7} 2 worktrees of this repository not staged")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_request_key_ignores_the_case_of_its_host_and_repository() {
        let lower = PrKey::new("github.com", "ada/widget", 77);
        let mixed = PrKey::new("GitHub.com", "Ada/Widget", 77);
        assert_eq!(lower, mixed);
        let mut set = std::collections::HashSet::new();
        set.insert(lower);
        assert!(set.contains(&mixed), "equal keys hash alike");
        assert_ne!(
            PrKey::new("github.com", "ada/widget", 77),
            PrKey::new("github.com", "ada/gadget", 77),
            "the same number in another repository is another pull request"
        );
        assert_ne!(
            PrKey::new("github.com", "ada/widget", 77),
            PrKey::new("github.example.com", "ada/widget", 77)
        );
    }

    #[test]
    fn an_open_draft_answer_becomes_a_draft_row_and_back() {
        let info = PrInfo {
            number: 5,
            state: PrState::Open,
            is_draft: true,
            title: "Sketch".to_string(),
            host: "github.com".to_string(),
            owner_repo: "ada/widget".to_string(),
            url: "https://github.com/ada/widget/pull/5".to_string(),
            ..PrInfo::default()
        };
        let recorded = Utc::now();
        let row = AgentPr::found(&info, recorded);
        assert_eq!(row.state, PrState::Draft);
        assert!(row.found && !row.attached && !row.hidden);
        assert_eq!(row.first_recorded_at, recorded);
        let stored = row.to_stored("s1");
        assert_eq!(stored.state, "OPEN", "a draft is stored as open");
        let back = row.to_info();
        assert_eq!(back.state, PrState::Open);
        assert!(back.is_draft);
        let merged = AgentPr::found(
            &PrInfo {
                state: PrState::Merged,
                is_draft: true,
                ..info
            },
            recorded,
        );
        assert_eq!(
            merged.state,
            PrState::Merged,
            "only an open pull request can be a draft"
        );
    }

    fn session_with_focus(last_focused_tab: Option<&str>) -> AgentSession {
        let now = Utc::now();
        AgentSession {
            id: "s1".to_string(),
            // Deliberately not the session id: the slot is a stored pointer at
            // a generated tab id, and a fixture that reused the session id
            // would let a comparison against `id` pass by coincidence.
            slot_tab_id: "slot-1".to_string(),
            provider: ProviderKind::new("claude"),
            workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "s1".to_string(),
                initial_branch: "s1".to_string(),
                branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                worktree_path: "/tmp/s1".to_string(),
            }),
            title: None,
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: last_focused_tab.map(std::string::ToString::to_string),
        }
    }

    /// An unrecognized stored value is a variant this binary has never heard
    /// of, written by a newer one. It must not be told to the user as one of
    /// the variants this binary DOES know: folding it into "attached" made the
    /// delete dialog assert "existed before this agent" about a branch nobody
    /// here can say anything about.
    #[test]
    fn an_unknown_provenance_says_only_what_is_known() {
        let unknown = BranchProvenance::from_str("something-a-newer-dux-writes");
        assert_eq!(unknown, BranchProvenance::Unknown);
        assert!(
            !unknown.dux_may_delete_branch(),
            "the safe direction is losing a cleanup, never losing a branch"
        );
        let note = unknown.kept_branches_note("feature", "feature");
        assert!(
            note.contains("is not a branch dux created"),
            "the one true thing about it, got {note:?}"
        );
        assert!(
            !note.contains("existed before this agent"),
            "and nothing this binary cannot know, got {note:?}"
        );
    }

    /// "Not dux's branch" and "you said no" are different sentences, and the
    /// second one must be available for a branch dux DID create.
    #[test]
    fn a_declined_branch_deletion_says_so_rather_than_blaming_the_provenance() {
        let declined = BranchKeptReason::UserDeclined.kept_branches_note("feature", "feature");
        assert!(
            declined.contains("was kept because you chose to keep it"),
            "got {declined:?}"
        );
        assert!(
            !declined.contains("existed before this agent"),
            "a branch dux created gets no provenance excuse, got {declined:?}"
        );
        assert!(
            declined.contains("git branch -D 'feature'"),
            "the branch outlives every dux surface, so the note names the way out, got {declined:?}"
        );

        let not_duxs = BranchKeptReason::NotDuxs(BranchProvenance::AttachedExisting)
            .kept_branches_note("feature", "feature");
        assert_eq!(
            not_duxs,
            BranchProvenance::AttachedExisting.kept_branches_note("feature", "feature"),
            "the provenance sentence has one author"
        );
    }

    /// A drifted agent keeps two branches, and the declined note must name both.
    #[test]
    fn a_declined_branch_deletion_names_both_branches_after_drift() {
        let note = BranchKeptReason::UserDeclined.kept_branches_note("moved-to", "born-on");
        assert!(note.contains("moved-to"), "got {note:?}");
        assert!(note.contains("born-on"), "got {note:?}");
    }

    fn folder_session(title: Option<&str>, folder_path: &str) -> AgentSession {
        let now = Utc::now();
        AgentSession {
            id: "sa1".to_string(),
            slot_tab_id: "sa1-slot".to_string(),
            provider: ProviderKind::new("claude"),
            workspace: AgentWorkspace::Folder(FolderWorkspace::chosen(folder_path.to_string())),
            title: title.map(str::to_string),
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
        }
    }

    // ── SHARED VECTORS with agentWorkspace.test.ts `sessionLabel` ──────────────
    //
    // The web has its own `sessionLabel`, and the two must name one agent the
    // same thing. The path cases below are the ones a split-on-slash gets wrong;
    // they are MEASURED here against `Path::file_name` and mirrored there.
    #[test]
    fn display_label_names_a_standalone_agent_after_its_folder() {
        // A title always wins, whatever the folder is called.
        assert_eq!(
            folder_session(Some("My notes"), "/home/someone/notes").display_label(),
            "My notes"
        );
        for (path, expected) in [
            ("/home/someone/notes", "notes"),
            // A trailing slash names the same folder.
            ("/home/someone/notes/", "notes"),
            // A trailing "." is not a name of its own.
            ("/home/someone/notes/.", "notes"),
            // The folder's name is converted into a valid agent name, the same
            // one creation gives an agent nobody named.
            ("/home/someone/My Notes", "My-Notes"),
            // A path whose last component is ".." has no name at all, so the
            // label is the fixed fallback rather than the word "..".
            ("/home/someone/notes/..", "standalone-agent"),
            // Nor has the root, nor the empty string.
            ("/", "standalone-agent"),
            ("", "standalone-agent"),
        ] {
            assert_eq!(
                folder_session(None, path).display_label(),
                expected,
                "for {path:?}"
            );
        }
    }

    #[test]
    fn slot_tab_id_names_the_agents_first_tab() {
        // The one resolver every slot-ness decision routes through: the answer
        // is whatever the session's stored pointer names, and it is NOT the
        // session id.
        let session = session_with_focus(None);
        assert_eq!(session.slot_tab_id().as_str(), "slot-1");
        assert_ne!(session.slot_tab_id().as_str(), session.id);
    }

    #[test]
    fn is_slot_tab_accepts_only_the_slot_tab_id() {
        // TWIN of the web's `isFirstTab` cases in `lib/agentTabs.test.ts`, which
        // asks the same question of the published `slot_tab_id` field.
        let session = session_with_focus(None);
        assert!(session.is_slot_tab(session.slot_tab_id()));
        assert!(!session.is_slot_tab(TabIdRef::new("t1")));
        assert!(!session.is_slot_tab(TabIdRef::new("")));
        // The session id is not a tab id, and slot-ness must not say it is.
        assert!(!session.is_slot_tab(TabIdRef::new(&session.id)));
    }

    #[test]
    fn resolved_focused_tab_none_falls_back_to_session_slot() {
        let session = session_with_focus(None);
        assert_eq!(
            session.resolved_focused_tab([TabIdRef::new("t1")]).as_str(),
            "slot-1"
        );
    }

    #[test]
    fn resolved_focused_tab_session_id_falls_back_to_session_slot() {
        // A remembered value naming the SESSION is not a tab at all, so it
        // resolves to the slot the way any other unusable memory does.
        let session = session_with_focus(Some("s1"));
        assert_eq!(
            session.resolved_focused_tab([TabIdRef::new("t1")]).as_str(),
            "slot-1"
        );
    }

    #[test]
    fn resolved_focused_tab_gone_tab_falls_back_to_session_slot() {
        let session = session_with_focus(Some("gone"));
        assert_eq!(
            session.resolved_focused_tab([TabIdRef::new("t1")]).as_str(),
            "slot-1"
        );
    }

    #[test]
    fn resolved_focused_tab_live_extra_tab_wins() {
        let session = session_with_focus(Some("t1"));
        assert_eq!(
            session
                .resolved_focused_tab([TabIdRef::new("t1"), TabIdRef::new("t2")])
                .as_str(),
            "t1"
        );
    }

    #[test]
    fn resolved_focused_tab_empty_live_set_falls_back() {
        let session = session_with_focus(Some("t1"));
        let empty: Vec<&TabIdRef> = Vec::new();
        assert_eq!(session.resolved_focused_tab(empty).as_str(), "slot-1");
    }

    fn managed() -> AgentWorkspace {
        crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
            project_id: "p1".to_string(),
            project_path: Some("/repo".to_string()),
            source_branch: "main".to_string(),
            branch_name: "s1".to_string(),
            initial_branch: "s1".to_string(),
            branch_provenance: BranchProvenance::CreatedByDux,
            worktree_path: "/tmp/s1".to_string(),
        })
    }

    fn folder() -> AgentWorkspace {
        AgentWorkspace::Folder(FolderWorkspace::chosen("/home/someone/notes".to_string()))
    }

    /// The whole point of the either/or: a standalone agent has no branch, and
    /// asking for one gets an honest "there is none" rather than an empty
    /// string some screen believes.
    #[test]
    fn a_folder_workspace_has_no_branch_identity_at_all() {
        let workspace = folder();
        assert_eq!(workspace.branch_name(), None);
        assert_eq!(workspace.source_branch(), None);
        assert_eq!(workspace.initial_branch(), None);
        assert_eq!(workspace.branch_provenance(), None);
        assert_eq!(workspace.project_id(), None);
        assert_eq!(workspace.project_path(), None);
        assert!(!workspace.supports_branch_git());
    }

    #[test]
    fn a_managed_workspace_answers_every_git_question() {
        let workspace = managed();
        assert_eq!(workspace.branch_name(), Some("s1"));
        assert_eq!(workspace.source_branch(), Some("main"));
        assert_eq!(workspace.initial_branch(), Some("s1"));
        assert_eq!(
            workspace.branch_provenance(),
            Some(BranchProvenance::CreatedByDux)
        );
        assert_eq!(workspace.project_id(), Some("p1"));
        assert_eq!(workspace.project_path(), Some("/repo"));
        assert!(workspace.supports_branch_git());
    }

    /// Both variants occupy a directory, and every consumer that only needs
    /// "where do I run" gets it without asking which kind this is.
    #[test]
    fn both_workspaces_name_the_directory_the_agent_occupies() {
        assert_eq!(managed().directory(), "/tmp/s1");
        assert_eq!(folder().directory(), "/home/someone/notes");
    }

    /// Nothing deletes the folder. This is the pin the whole feature rests on.
    #[test]
    fn deleting_a_standalone_agent_may_never_remove_its_folder() {
        assert!(
            !folder().deletion_may_remove_directory(),
            "the folder is the user's, and dux never created it"
        );
        assert!(
            managed().deletion_may_remove_directory(),
            "a managed worktree is dux's own and is removed as always"
        );
    }

    /// A folder workspace has no provenance to consult, so branch deletion is
    /// not merely refused, it is unaskable.
    #[test]
    fn a_folder_workspace_never_lets_dux_delete_a_branch() {
        assert!(!folder().dux_may_delete_branch());
        assert!(managed().dux_may_delete_branch());
    }

    #[test]
    fn the_workspace_kind_round_trips_through_its_stored_text() {
        assert_eq!(
            AgentWorkspaceKind::from_str(AgentWorkspaceKind::Managed.as_str()),
            AgentWorkspaceKind::Managed
        );
        assert_eq!(
            AgentWorkspaceKind::from_str(AgentWorkspaceKind::Folder.as_str()),
            AgentWorkspaceKind::Folder
        );
    }

    /// An unrecognized kind is a variant a newer dux wrote. Reading it as a
    /// folder would hand the user's directory to code that believes it may
    /// delete it, so the safe guess is the shape whose git fields are all
    /// present in the row already.
    #[test]
    fn an_unknown_workspace_kind_reads_as_managed() {
        assert_eq!(
            AgentWorkspaceKind::from_str("something-a-newer-dux-writes"),
            AgentWorkspaceKind::Managed
        );
    }

    fn external() -> AgentWorkspace {
        AgentWorkspace::External(ExternalWorkspace {
            project_id: "p1".to_string(),
            project_path: Some("/repo".to_string()),
            source_branch: "main".to_string(),
            branch_name: "mine".to_string(),
            initial_branch: "mine-at-attach".to_string(),
            worktree_path: "/home/someone/repo-mine".to_string(),
        })
    }

    #[test]
    fn the_external_kind_round_trips_through_its_stored_text() {
        assert_eq!(AgentWorkspaceKind::External.as_str(), "external");
        assert_eq!(
            AgentWorkspaceKind::from_str("external"),
            AgentWorkspaceKind::External
        );
    }

    /// Every named question over the three kinds. The person's own worktree
    /// answers its git identity like a managed one, and every question that
    /// could let dux remove, move or own something answers as a folder the
    /// user chose does.
    #[test]
    fn every_workspace_question_answers_for_each_of_the_three_kinds() {
        let (managed, folder, external) = (managed(), folder(), external());

        assert_eq!(managed.kind(), AgentWorkspaceKind::Managed);
        assert_eq!(folder.kind(), AgentWorkspaceKind::Folder);
        assert_eq!(external.kind(), AgentWorkspaceKind::External);

        assert_eq!(external.directory(), "/home/someone/repo-mine");
        assert_eq!(managed.managed_worktree(), Some("/tmp/s1"));
        assert_eq!(folder.managed_worktree(), None);
        assert_eq!(external.managed_worktree(), None);
        assert_eq!(external.folder_path(), None);

        assert_eq!(external.project_id(), Some("p1"));
        assert_eq!(external.project_path(), Some("/repo"));
        assert_eq!(external.branch_name(), Some("mine"));
        assert_eq!(external.source_branch(), Some("main"));
        assert_eq!(external.initial_branch(), Some("mine-at-attach"));
        assert_eq!(external.branch_provenance(), None);

        assert!(external.supports_branch_git());
        assert!(!external.takes_other_agents());

        assert!(managed.deletion_may_remove_directory());
        assert!(!folder.deletion_may_remove_directory());
        assert!(!external.deletion_may_remove_directory());

        assert_eq!(
            external.folder_removal_right(),
            FolderRemovalRight::ExternalWorktree {
                path: "/home/someone/repo-mine"
            }
        );
        assert!(!external.folder_created_by_dux());
        assert!(!external.dux_may_delete_branch());

        assert!(external.as_managed().is_none());
        assert!(external.clone().as_managed_mut().is_none());

        assert!(managed.supports_branch_rename());
        assert!(!folder.supports_branch_rename());
        assert!(!external.supports_branch_rename());

        assert!(managed.removal_ends_its_processes());
        assert!(!folder.removal_ends_its_processes());
        assert!(!external.removal_ends_its_processes());
    }

    /// The view the features both project kinds share: it carries the
    /// external worktree's own path, and a standalone folder has none.
    #[test]
    fn the_project_worktree_view_exists_for_both_project_kinds_only() {
        assert_eq!(
            external().project_worktree(),
            Some(ProjectWorktree {
                project_id: "p1",
                project_path: Some("/repo"),
                source_branch: "main",
                branch_name: "mine",
                initial_branch: "mine-at-attach",
                worktree_path: "/home/someone/repo-mine",
            })
        );
        assert_eq!(
            managed().project_worktree().map(|view| view.worktree_path),
            Some("/tmp/s1")
        );
        assert_eq!(folder().project_worktree(), None);
    }

    #[test]
    fn a_branch_name_is_written_only_where_there_is_a_branch() {
        let mut external = external();
        assert!(external.set_branch_name("moved-on"));
        assert_eq!(external.branch_name(), Some("moved-on"));
        assert_eq!(external.initial_branch(), Some("mine-at-attach"));
        let mut managed = managed();
        assert!(managed.set_branch_name("moved-on"));
        assert_eq!(managed.branch_name(), Some("moved-on"));
        let mut folder = folder();
        assert!(!folder.set_branch_name("moved-on"));
        assert_eq!(folder.branch_name(), None);
    }

    /// dux did not mint the person's branch, so no age is claimed for it, and
    /// an untitled agent is named after the branch it is on.
    #[test]
    fn an_external_agent_is_named_after_its_branch_and_never_minted_it() {
        let mut session = folder_session(None, "/unused");
        session.workspace = external();
        assert_eq!(session.display_label(), "mine");
        assert_eq!(session.branch_minted_at(None), None);
        assert_eq!(session.branch_minted_at(Some("mine")), None);
    }
}
