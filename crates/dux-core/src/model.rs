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

/// GitHub CLI availability status.
///
/// First probed at startup, and RE-probed whenever the GitHub integration is
/// switched from off to on and on every config reload, on both surfaces. It is
/// last-known-good rather than a once-per-process value: a decisive probe
/// replaces it, and a transient failure leaves the previous value standing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GhStatus {
    /// Not yet checked.
    #[default]
    Unknown,
    /// `gh` binary not found on PATH.
    NotInstalled,
    /// `gh` found, and it said plainly that nobody is logged in. Authoritative
    /// about what `gh` reported, so it never overwrites a working state on a
    /// guess; dux still re-checks on its timer, because `gh auth login` in
    /// another terminal is exactly how this state ends.
    NotAuthenticated,
    /// `gh` found, but it could not be consulted: it timed out, failed to
    /// launch, or answered with a rate limit, an API error or a network fault.
    ///
    /// NOT authoritative. It is the honest name for "dux does not know yet",
    /// and it exists because recording it as [`Self::NotAuthenticated`] latched
    /// a momentary HTTP 403 into "you are logged out" for the whole run, hiding
    /// every pull-request affordance on both surfaces until dux restarted. dux
    /// re-probes on a timer while the status sits here.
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

    /// The state text the database and GitHub use, which has no draft: a
    /// draft is stored as `OPEN` with a separate flag, so an older dux reading
    /// the row decodes it as open instead of dropping it.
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

/// Which pull request a row is: its host, repository and number. Two keys are
/// equal when the host and the repository match ignoring ASCII case, because
/// GitHub treats both case-insensitively.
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
    /// When this project was first added, as persisted in the SQLite `projects`
    /// table. This is derived/runtime state (not portable config), surfaced so
    /// clients can show an "added" date. `None` for projects constructed
    /// in-memory before a store row exists (e.g. during creation/migration).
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
/// may delete the branch.
///
/// A worktree-removing delete force-deletes only branches dux minted for the
/// agent: one that existed before it, or came with an adopted worktree, must
/// survive. Recorded once at creation and never updated afterwards.
///
/// What counts as "existed before" is per create arm. A plain create attaches to
/// a branch the user typed and confirmed against a preflight naming its
/// location, so a remote-only branch is still the branch they chose and keeps
/// `AttachedExisting`. The PR arm's name comes from the pull request rather than
/// the user, so it asks only whether `refs/heads/<name>` existed before dux ran:
/// against a remote-only ref, `git worktree add` DWIMs the local branch into
/// existence, which makes it dux's own work. Only local refs are ever in play.
///
/// There is deliberately no `Default`: a struct-update literal silently filling
/// in `CreatedByDux` would be a force-delete of a user's branch decided by
/// nobody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchProvenance {
    /// dux created the branch for this agent: a fresh create, a fork, or a PR
    /// arm that put `refs/heads/<name>` there itself, whether by fetching the
    /// pull request head or by checking out a remote-tracking ref that had no
    /// local branch yet. Deleting the agent may delete the branch: no local
    /// branch existed before dux made it.
    CreatedByDux,
    /// The agent was attached to a branch that already existed. The branch is
    /// the user's; deleting the agent keeps it.
    AttachedExisting,
    /// The agent was adopted from a worktree that already existed, branch and
    /// all. The branch is the user's; deleting the agent keeps it.
    Adopted,
    /// The stored value is one this binary has never heard of, written by a
    /// newer dux. Treated exactly like a user's branch for every DECISION
    /// (nothing is deleted on a guess), and given its own copy, because
    /// folding it into `AttachedExisting` made the delete dialog assert
    /// "existed before this agent" about a branch nobody here can say
    /// anything about.
    Unknown,
}

impl BranchProvenance {
    /// The stored spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CreatedByDux => "created",
            Self::AttachedExisting => "attached",
            Self::Adopted => "adopted",
            // Round-tripping this would rewrite a newer dux's value with a
            // word it does not know either. It never happens: provenance is
            // written on INSERT only, and an INSERT is a session this binary
            // just created, which always has a real variant.
            Self::Unknown => "unknown",
        }
    }

    /// Parse the stored text. **An unrecognized value is NOT treated as
    /// created**: a future binary may write a variant this one has never heard
    /// of, and guessing "dux made it" would force-delete a branch on that
    /// guess. Losing a cleanup is recoverable; losing a branch is not. This is
    /// distinct from the MIGRATION default (`'created'`, which preserves
    /// today's behavior for rows written before the column existed and whose
    /// true provenance is unknowable).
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

    /// Whether deleting this agent may delete its branches **unasked**: the
    /// answer for a caller with no dialog in front of it, and the state the
    /// delete dialogs' "also delete the branch" checkbox starts in.
    ///
    /// It is no longer the last word: a ticked or unticked box answers the
    /// question for the branches it names (see [`crate::branch_history`]).
    pub fn dux_may_delete_branch(&self) -> bool {
        matches!(self, Self::CreatedByDux)
    }

    /// Why this agent's pre-existing branch is not dux's to delete, as a
    /// sentence fragment following the branch name.
    ///
    /// Public because every surface that has to write that sentence must write
    /// THIS one: the TUI's delete-agent dialog hand-rolled a second, shorter
    /// wording of it and drifted on the adopted case.
    pub fn kept_reason(&self) -> &'static str {
        match self {
            // Never rendered: a created-by-dux agent's branches are deleted, so
            // no keep sentence is written for it. Answered anyway so the match
            // stays exhaustive and a future caller cannot get a panic.
            Self::CreatedByDux => "was created by dux",
            Self::AttachedExisting => "existed before this agent",
            Self::Adopted => "came with the worktree this agent adopted",
            // The only true thing this binary can say about a value it does
            // not recognize. It is enough to justify the branch surviving,
            // which is the whole job of this sentence.
            Self::Unknown => "is not a branch dux created",
        }
    }

    /// The sentence(s) naming every branch a worktree-removing delete kept, with
    /// a per-branch reason.
    ///
    /// When the agent drifted off the branch it was born on, two branches
    /// survive and only the birth one predates the agent, so each is named for
    /// what it is. Names `git branch -D`, because once the worktree is gone no
    /// dux surface can reach the branch. Shared by the TUI status line and the
    /// web toast.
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

/// Why a worktree-removing delete left the agent's branches on disk.
///
/// Two genuinely different sentences, which is why this is not a bool: "that
/// branch was never dux's to delete" and "you asked dux not to" are different
/// facts, and only the first of them tells the user something they did not
/// already know.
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

/// Which of the two shapes an [`AgentWorkspace`] is, as a bare tag. Persisted
/// in its own additive SQLite column and carried on the wire, so a reader can
/// decide how to read the rest of the row BEFORE believing any git field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentWorkspaceKind {
    /// A working copy dux created and owns.
    Managed,
    /// A folder the user already had, which dux only visits.
    Folder,
}

impl AgentWorkspaceKind {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Folder => "folder",
        }
    }

    /// Parse the stored kind. **An unrecognized value reads as managed**, which
    /// is the opposite of the safety direction [`BranchProvenance::from_str`]
    /// takes, and deliberately so. The danger here is the reverse one: reading
    /// an unknown kind as a folder would hand a path dux does not understand to
    /// the folder rules, where the delete flow believes the directory is the
    /// user's and every git question answers "none". Reading it as managed
    /// keeps every guard that protects a directory dux might own, which is the
    /// side to be wrong on for a row this binary cannot classify. What such a
    /// row's git columns actually contain is unknown, so the surfaces render
    /// whatever is there rather than anything trustworthy; that is the accepted
    /// cost. The arm is reachable only from a row written by a newer dux, or one
    /// edited by hand.
    #[expect(
        clippy::should_implement_trait,
        reason = "an infallible parse with its own fallback, which FromStr (a fallible parse) would not express"
    )]
    pub fn from_str(value: &str) -> Self {
        match value {
            "folder" => Self::Folder,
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
    /// The branch this agent was created on. Immutable identity: unlike
    /// `branch_name` (which the branch-sync poller and intentional renames keep
    /// in step with the worktree's actual current branch), `initial_branch` is
    /// set once at creation and never mutated afterward. Surfaced so the UI can
    /// show branch lineage and flag drift when `branch_name != initial_branch`.
    pub initial_branch: String,
    /// Where this agent's branch came from, and therefore whether deleting the
    /// agent may delete the branch. Set once at creation and never mutated (the
    /// storage layer writes it on INSERT only). See [`BranchProvenance`].
    pub branch_provenance: BranchProvenance,
    /// The working copy's path.
    pub worktree_path: String,
}

/// Everything a standalone agent carries: its folder and who made it. No
/// project, no branch, no branch provenance, because there are none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderWorkspace {
    /// The directory the agent runs in. dux never moves it, whoever made it.
    /// The worktree manager lists a worktree it is in as busy, and in a folder
    /// the user chose dux's hidden upload directory stays after the agent is
    /// deleted.
    pub folder_path: String,
    /// Whether the user chose the folder or dux created it, which decides
    /// whether deleting the agent may delete the folder. Set once at creation
    /// and never changed (the storage layer writes it on INSERT only).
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
    /// A folder dux created for this agent, with the identity the directory
    /// had when dux created it. dux removes it only while the directory at
    /// that path still holds this identity's mark.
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

/// The directory dux created: its device and inode numbers when it was
/// created, and the random mark in its marker file (see
/// [`crate::agent_folders::MARKER_FILE_NAME`]). The mark alone decides whether
/// a directory is the one dux created; the numbers change across a reboot or
/// a restore from backup, and are only recorded.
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

/// Where an agent lives, and therefore what dux is allowed to do there: a
/// working copy dux created and owns, or a folder the user already had.
///
/// The two shapes are exclusive by construction and every git field lives inside
/// the managed one, so no screen can read a faked empty branch for a folder.
/// Every question about an agent's home is answered by a method here whose body
/// is an exhaustive match, never a `matches!` at the call site, which keeps
/// compiling and silently answers "no" when a variant is added:
///
/// - Location ([`AgentWorkspace::directory`],
///   [`AgentWorkspace::managed_worktree`]): where does this agent run, and is
///   that directory a git working copy dux owns?
/// - Capability ([`AgentWorkspace::supports_branch_git`]): may the
///   branch-identity git features run against this agent at all?
/// - Teardown ([`AgentWorkspace::deletion_may_remove_directory`],
///   [`AgentWorkspace::dux_may_delete_branch`]): what may deleting this agent
///   remove?
/// - Association ([`AgentWorkspace::project_id`],
///   [`AgentWorkspace::project_path`]): which project owns this agent, if any?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentWorkspace {
    /// A working copy dux created for this agent, inside dux's managed area,
    /// on a branch dux minted, attached or adopted.
    Managed(ManagedWorkspace),
    /// A standalone agent's folder: one the user already had, or one dux
    /// created for it (see [`FolderOrigin`]).
    Folder(FolderWorkspace),
}

impl AgentWorkspace {
    /// The bare kind tag, for persistence and the wire.
    pub fn kind(&self) -> AgentWorkspaceKind {
        match self {
            Self::Managed(_) => AgentWorkspaceKind::Managed,
            Self::Folder(_) => AgentWorkspaceKind::Folder,
        }
    }

    /// The directory this agent occupies: where the provider is spawned, where
    /// the editor is rooted, where uploads land. Both shapes have one, so this
    /// is what every consumer that only needs a working directory should ask
    /// for. It is NOT a promise that git can run here.
    pub fn directory(&self) -> &str {
        match self {
            Self::Managed(managed) => managed.worktree_path.as_str(),
            Self::Folder(folder) => folder.folder_path.as_str(),
        }
    }

    /// The directory as a git working copy dux owns, or `None` when it is the
    /// user's folder. Ask this, not [`Self::directory`], whenever the answer
    /// feeds a git command that assumes dux minted the checkout.
    pub fn managed_worktree(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.worktree_path.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// The user's folder, or `None` for a managed working copy.
    pub fn folder_path(&self) -> Option<&str> {
        match self {
            Self::Managed(_) => None,
            Self::Folder(folder) => Some(folder.folder_path.as_str()),
        }
    }

    /// The owning project's id, or `None` for a standalone folder.
    pub fn project_id(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.project_id.as_str()),
            // Structurally project-less, forever: a faked empty project id
            // would let the sidebar drop the row, collapse per-agent logs into
            // one directory, and let a project removal mass-delete every
            // standalone agent.
            Self::Folder(_) => None,
        }
    }

    /// The owning project's path, or `None` for a standalone folder or when unknown.
    pub fn project_path(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => managed.project_path.as_deref(),
            Self::Folder(_) => None,
        }
    }

    /// The branch the working copy is on, or `None` for a standalone folder.
    pub fn branch_name(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.branch_name.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// The branch the agent's branch was created from, or `None` for a standalone folder.
    pub fn source_branch(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.source_branch.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// The branch the agent was created on, or `None` for a standalone folder.
    pub fn initial_branch(&self) -> Option<&str> {
        match self {
            Self::Managed(managed) => Some(managed.initial_branch.as_str()),
            Self::Folder(_) => None,
        }
    }

    /// Where the agent's branch came from, or `None` for a standalone folder, which has no branch.
    pub fn branch_provenance(&self) -> Option<BranchProvenance> {
        match self {
            Self::Managed(managed) => Some(managed.branch_provenance),
            // There is no provenance to consult, which is stronger than
            // "provenance says no": the question cannot be asked.
            Self::Folder(_) => None,
        }
    }

    /// Whether the branch-identity git features exist for this agent at all:
    /// push, pull, fork, pull requests, branch rename and display, provenance,
    /// the worktree manager. These are about a branch dux manages, and a
    /// standalone agent has none whatever its folder contains.
    ///
    /// This is NOT the question the changes panel asks. That one is folder
    /// driven and answered live by repository detection, because a standalone
    /// agent pointed at a repository gets a real changes panel.
    pub fn supports_branch_git(&self) -> bool {
        match self {
            Self::Managed(_) => true,
            Self::Folder(_) => false,
        }
    }

    /// Whether deleting this agent may remove the directory it occupies as a
    /// worktree removal. A standalone agent's folder never goes through the
    /// worktree removal; [`Self::folder_removal_right`] answers for it.
    pub(crate) fn deletion_may_remove_directory(&self) -> bool {
        match self {
            Self::Managed(_) => true,
            Self::Folder(_) => false,
        }
    }

    /// What deleting this agent may do with its standalone folder.
    pub fn folder_removal_right(&self) -> FolderRemovalRight<'_> {
        match self {
            Self::Managed(_) => FolderRemovalRight::NotAFolder,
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
            FolderRemovalRight::NotAFolder | FolderRemovalRight::ChosenByUser { .. } => false,
        }
    }

    /// Whether deleting this agent may delete a branch. Delegates to the
    /// provenance for a managed working copy, and is unconditionally false for
    /// a folder, which has no branch of dux's to delete.
    pub fn dux_may_delete_branch(&self) -> bool {
        match self {
            Self::Managed(managed) => managed.branch_provenance.dux_may_delete_branch(),
            Self::Folder(_) => false,
        }
    }

    /// The managed payload, for the few sites that legitimately need several
    /// git fields at once and have already established the agent is managed.
    pub fn as_managed(&self) -> Option<&ManagedWorkspace> {
        match self {
            Self::Managed(managed) => Some(managed),
            Self::Folder(_) => None,
        }
    }

    /// Mutable managed payload, for the branch-sync poller and the rename path,
    /// which are the only writers of a branch name after creation.
    pub fn as_managed_mut(&mut self) -> Option<&mut ManagedWorkspace> {
        match self {
            Self::Managed(managed) => Some(managed),
            Self::Folder(_) => None,
        }
    }
}

/// An agent: its provider, its workspace, and the state dux keeps about it.
#[derive(Clone, Debug)]
pub struct AgentSession {
    /// The session's unique id.
    pub id: String,
    /// The id of this agent's **session-slot tab**: a pointer into `agent_tabs`,
    /// stored in the session row. Read it through
    /// [`AgentSession::slot_tab_id`], never directly, so slot-ness stays one
    /// question with one answer. Every tab, the first one included, has its own
    /// `agent_tabs` row, and this names which of them currently occupies the
    /// slot. It is a generated id and is deliberately NOT the session id.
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
    /// The tab id the user last focused on this agent, remembered so switching
    /// away and back (either surface, and across restarts) restores it. `None`
    /// means "no memory recorded" and resolves to the session-slot tab (see
    /// [`AgentSession::slot_tab_id`]). A remembered value naming the slot tab, or
    /// one that no longer names a live extra tab, also resolves to it. See
    /// [`AgentSession::resolved_focused_tab`]. Derived runtime/UI state: kept in
    /// SQLite via a dedicated setter, never in portable config, and deliberately
    /// excluded from `upsert_session`'s hot-path SET/INSERT lists so status
    /// churn can never clobber it.
    pub last_focused_tab: Option<String>,
}

impl AgentSession {
    /// Where this agent runs. Both kinds of workspace have a directory; this
    /// one is NOT a promise that git can run in it. See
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

    /// When the branch this agent is on was born, if dux minted it: the
    /// agent's creation, for an agent still on the branch dux created for it,
    /// whether under the name it was born with or, when an explicit rename
    /// moved it, under `renamed_to`, the name that rename gave it.
    /// `None` for a branch that existed before the agent (whatever its history
    /// before then is, it is not dux's to bound), for a branch the agent has
    /// since drifted onto, and for a standalone agent, which has no branch.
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

    /// The name to show for this agent: its durable title when it has one, the
    /// branch it tracks otherwise.
    ///
    /// Creation always gives a standalone agent a title, but the folder-name
    /// fallback below is genuinely reachable: the web's rename CLEARS the title
    /// when it is submitted empty (so a managed agent's row goes back to
    /// tracking its branch), and for a standalone agent the folder's own
    /// name is what the row falls back to. That fallback is the reason clearing
    /// a standalone title is allowed at all rather than being a way to make an
    /// agent nameless.
    pub fn display_label(&self) -> String {
        if let Some(title) = self.title.clone() {
            return title;
        }
        match &self.workspace {
            AgentWorkspace::Managed(managed) => managed.branch_name.clone(),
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

    /// The id of this agent's **session-slot tab**: its first tab. Closing that
    /// tab hands the slot to the leftmost other tab, so this pointer moves;
    /// what cannot be closed is an agent's only tab.
    ///
    /// A stored pointer into `agent_tabs`, read from the
    /// [`slot_tab_id`](AgentSession::slot_tab_id) column. It is a generated tab
    /// id and never the session id, so every slot-ness decision in both crates
    /// has to come here (or to [`AgentSession::is_slot_tab`] and the `Engine`
    /// wrappers) rather than compare a tab id against `self.id` inline.
    /// The answer is a [`TabIdRef`], not a `&str`, so a caller wanting a tab id
    /// cannot reach for `session.id` instead: that does not type-check in a
    /// tab-id position. See [`crate::ids`].
    pub fn slot_tab_id(&self) -> &TabIdRef {
        TabIdRef::new(&self.slot_tab_id)
    }

    /// Whether `tab_id` names this agent's session-slot tab. See
    /// [`AgentSession::slot_tab_id`].
    pub fn is_slot_tab(&self, tab_id: &TabIdRef) -> bool {
        self.slot_tab_id() == tab_id
    }

    /// Resolve the tab to focus: the remembered tab when it is a real, still-open
    /// extra tab of this session; the session-slot tab otherwise. `None`, the
    /// slot tab's own id, and a closed/foreign tab id all resolve to the
    /// session-slot tab.
    ///
    /// `last_focused_tab` is a remembered string of unknown provenance (it comes
    /// back out of SQLite), so it is named as a tab id here, at the point where
    /// it is first compared against one.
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

/// A persisted provider tab belonging to an agent session. EVERY tab is one of
/// these, the agent's first included; which of them occupies the session slot is
/// the session record's `slot_tab_id` pointer. Kept in SQLite (derived runtime
/// state), never in portable config. `sort_order` is an append-only stamp: the
/// slot tab is written at 0 and extras are appended above it. It orders the
/// EXTRAS in practice, because both surfaces put the slot tab first by following
/// the session's pointer rather than by comparing stamps. A promotion keeps the
/// promoted row's stamp exactly as it was, so the remaining extras stay in the
/// order the user has been looking at; keeping the original slot tab at the
/// bottom of the range is what makes that true.
#[derive(Clone, Debug)]
pub struct AgentTab {
    /// The tab's unique id.
    pub id: String,
    /// The agent session the tab belongs to.
    pub session_id: String,
    /// The provider the tab runs.
    pub provider: ProviderKind,
    /// The tab's position in the agent's strip, ascending. Positions are the
    /// user's own order: a reorder rewrites all of them and a new tab takes the
    /// next one after the highest, so the slot tab can hold any of them.
    pub sort_order: i64,
    /// When the tab was created.
    pub created_at: DateTime<Utc>,
}

/// The one comparator that decides which tab comes before which, on every
/// surface: `sort_order`, then `created_at`, then the id.
///
/// The id is the final tiebreak so the answer is deterministic even for two tabs
/// holding the same position, because the engine holds its tabs in a `HashMap`
/// whose iteration order is not. Positions are distinct by construction, so this
/// is parity across the orderings rather than a fix: the TUI strip, the web strip
/// and the promotion successor must not be able to disagree about which pill
/// comes first.
pub(crate) fn tab_display_order(a: &AgentTab, b: &AgentTab) -> std::cmp::Ordering {
    a.sort_order
        .cmp(&b.sort_order)
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
}

/// Where the slot tab sits among `extras`, which are already in
/// [`tab_display_order`]: the index it takes in the whole strip. A tie goes to
/// the slot tab, so the answer is deterministic even for a position the data
/// should never repeat. Both the engine's id order and the wire's tab list place
/// the slot tab through this, so they cannot disagree.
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
    /// counts. Deliberately NOT the same fact as `diff_excluded`: both rows
    /// arrive from `--numstat` as `-\t-`, and calling a text file binary
    /// because its repository refuses to diff it is a lie every surface would
    /// then repeat.
    pub binary: bool,
    /// True for a file the repository excludes from diffs, i.e. one a
    /// `.gitattributes` marks `-diff`. git will not count its lines, so the row
    /// has no counts, but the file is text and the in-process diff viewer opens
    /// it normally. Never true at the same time as `binary`: the attribute
    /// alone does not settle it, because the `binary` macro unsets `diff` too,
    /// so the content is sniffed before a row claims this.
    pub diff_excluded: bool,
    /// Where a rename or copy came from, for the surfaces that have to know
    /// which OTHER directory also changed. None for every other status.
    pub renamed_from: Option<String>,
    /// Whether this row is one file or a whole folder folded into one row.
    pub kind: ChangedFileKind,
}

/// What one changed-files row stands for.
///
/// A folder is folded the way `git status` folds one by default: a directory
/// with nothing tracked inside it is ONE row, not one row per file, because a
/// `node_modules` of thirty thousand files listed individually buried every
/// real change and cost the browser megabytes. The row's `path` is the
/// directory itself with no trailing slash, so the ordinary git verbs (`add`,
/// `reset`, delete) act on the whole folder when handed it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ChangedFileKind {
    /// One file (or one symlink, or one submodule entry git tracks).
    #[default]
    File,
    /// A folder standing for every file inside it. On the unstaged side
    /// (status `?`) it is a directory with nothing tracked inside it, exactly
    /// the entry `git status` itself reports. On the staged side (status `A`)
    /// it is a directory HEAD does not have whose every staged entry is newly
    /// added, which is what the same folder becomes once it is staged whole.
    Directory(FolderContents),
    /// An untracked directory that holds a repository of its own. git does not
    /// look inside another repository, so neither does dux: there is no file
    /// count to give and nothing to expand, and the row says what it is.
    NestedRepository,
    /// An untracked directory that is a linked worktree of this SAME
    /// repository (its `.git` is a file pointing into this repository's
    /// `worktrees/`). git reports it like a repository of its own, but it is
    /// not one: none of its history lives in it, and deleting the directory
    /// would leave the repository believing the worktree still exists. dux
    /// does not delete it; the worktree manager removes it properly.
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
    /// How many linked worktrees of this same repository sit inside. git
    /// reports them like repositories of their own, but they are not, so they
    /// are counted and named apart; deleting or staging the folder keeps them
    /// out just the same.
    pub linked_worktrees: usize,
    /// A cheap fingerprint of the files inside: their paths, sizes and
    /// modification times, hashed. It moves when a file inside is edited, which
    /// the count alone does not, and that is what tells a surface to look at an
    /// expanded folder or an open buffer again. `None` when the folder holds
    /// more files than one read is allowed to stat (see the listing's budget):
    /// such a folder is followed by its count alone, and an edit that keeps the
    /// count is not noticed until something else asks. That gap is accepted,
    /// because statting a thirty-thousand-file dependency folder on every poll
    /// is the cost folding exists to avoid. On the staged side it is taken from
    /// the index instead, each entry's path, mode and object id, read in the
    /// same pass that counts the folder, so a rename or a re-add inside a
    /// staged folder moves it; an edit since staging is its own unstaged row.
    pub fingerprint: Option<u64>,
    /// Staged side only: how many repositories of their own inside the folder
    /// were left untracked, because staging a folder leaves them out. They do
    /// not keep the folder from folding, so the row has to say they are not in
    /// the index. Always zero on the untracked side.
    pub repositories_not_staged: usize,
    /// Staged side only: the same, for worktrees of this repository.
    pub worktrees_not_staged: usize,
    /// The bare repositories inside the folder (the folder itself when it is
    /// one), as worktree-relative paths. git lists their contents as ordinary
    /// files, so they are counted in `file_count`, staged with the folder and
    /// listed when it is expanded; a folder delete keeps them, so the delete
    /// dialogs name them.
    pub bare_repositories: Vec<String>,
    /// How many of `file_count` sit inside those bare repositories, which a
    /// folder delete leaves: it deletes the rest.
    pub files_in_bare_repositories: usize,
    /// The repositories of their own and worktrees of this repository inside
    /// the folder (on the staged side, the ones its stage left out), as
    /// worktree-relative paths. Nothing inside one is a change of this
    /// repository, so a surface marking paths by this row leaves them alone.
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
    /// True for a row that stands for a folder rather than one file.
    pub fn is_folder(&self) -> bool {
        match self.kind {
            ChangedFileKind::File => false,
            ChangedFileKind::Directory { .. }
            | ChangedFileKind::NestedRepository
            | ChangedFileKind::LinkedWorktree => true,
        }
    }

    /// True for a folder row whose contents can be listed underneath it.
    pub fn is_expandable(&self) -> bool {
        match self.kind {
            ChangedFileKind::Directory { .. } => true,
            ChangedFileKind::File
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

/// The row in `files` that answers for `path`: the row with exactly that path,
/// or else the folded folder the path sits inside. `None` when neither exists.
///
/// This is how an action on a file the user reached by expanding a folder is
/// validated: the file is not a row of its own in the listing, but the folder
/// it lives in is, and that is the proof it is a real change in this worktree.
///
/// "Inside" is decided on the path's text, so only a plain path can be inside
/// anything: `node_modules/..` is the worktree root and `node_modules/../README`
/// is a tracked file, and either one taken for a file of the folder would hand
/// a destructive act the wrong target. See [`is_plain_relative_path`].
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

/// True when `path` is a relative path in its simplest spelling: not empty,
/// not starting with `/`, and every `/`-separated component a real name (none
/// empty, none `.` or `..`). This is the form git itself prints paths in, and
/// the only form in which "is this path inside that folder" can be answered by
/// comparing text. See [`is_plain_relative_path`] for the stricter form.
pub fn is_lexically_normal_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

/// [`is_lexically_normal_path`], and no backslash anywhere. On the platforms
/// dux runs on a backslash is an ordinary name character and cannot climb out
/// of anything, but a name that reads like a Windows traversal has no business
/// being answered for by a folder row: the cost is that a file with a backslash
/// in its name, inside a folded folder, is acted on through the folder rather
/// than on its own.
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

/// The words a folder row's count is written in: `1 file`, `28,747 files`,
/// `3 files and 1 nested repository`, or `nested repository` for a repository
/// dux does not look inside. `None` for an ordinary file row, which carries
/// line counts instead.
pub fn folder_count_label(file: &ChangedFile) -> Option<String> {
    match &file.kind {
        ChangedFileKind::File => None,
        ChangedFileKind::Directory(contents) => Some(folder_contents_words(contents)),
        ChangedFileKind::NestedRepository => Some("nested repository".to_string()),
        ChangedFileKind::LinkedWorktree => Some("worktree of this repository".to_string()),
    }
}

/// A folder's contents in words, nested repositories named only when there
/// are some, and a staged folder's left-out repositories after a middle dot:
/// "5 files · 1 nested repository not staged".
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

/// Who a companion terminal belongs to. A terminal is owned by exactly one
/// owner: an agent session (spawned in that agent's worktree), a project
/// (a "project terminal", spawned at the project's repo root with no agent
/// attached), or nothing at all (a "standalone terminal", spawned in the user's
/// home directory, belonging to no project and no agent). Ownership never
/// changes after spawn.
///
/// Deliberately no bare-id accessor: every consumer must `match`, and
/// `Standalone` carries no id at all, so code reaching for one has to say what
/// it does without. Every question about ownership is likewise answered by a
/// method here whose body is an exhaustive match, never a `matches!` at the call
/// site, which keeps compiling and silently answers "no" when a variant is
/// added:
///
/// - Route membership ([`TerminalOwner::is_at_route`]): may this terminal be
///   reached at a given nested REST/websocket address?
/// - Teardown ([`TerminalOwner::closed_by_session_delete`],
///   [`TerminalOwner::closed_by_project_removal`]): does removing that owner
///   close this terminal?
/// - Presentation ([`TerminalOwner::as_ref`] and
///   [`crate::viewmodel::TerminalOwnerView`]): how is the owner named to the
///   user, and what does the browser receive?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalOwner {
    /// Owned by an agent session; the payload is the session id.
    Session(String),
    /// Owned by a project; the payload is the project id.
    Project(String),
    /// Owned by nothing at all: a standalone terminal, opened in the user's home
    /// directory with no project and no agent behind it. There is no payload
    /// because there is no owner to name; the row identifies it by the directory
    /// it is in ([`crate::viewmodel::TerminalView::cwd_label`]) instead.
    Standalone,
}

/// A terminal address in the REST/websocket route space: the owner id baked into
/// the path (`/api/v1/sessions/:id/terminals/...`,
/// `/ws/projects/:id/terminals/...`), or the un-nested standalone address
/// (`/api/v1/terminals/...`, `/ws/terminals/...`) which names no owner because a
/// standalone terminal has none. Paired with [`TerminalOwner::is_at_route`] so a
/// cross-owner attach/delete can only ever be decided by an exhaustive match
/// over BOTH the owner and the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalRoute<'a> {
    /// The session-nested address; the payload is the `:id` from the path.
    Session(&'a str),
    /// The project-nested address; the payload is the `:id` from the path.
    Project(&'a str),
    /// The un-nested address, which carries no owner id at all.
    Standalone,
}

/// A borrowed view of a [`TerminalOwner`], for consumers that only need to name
/// the owner (rendering a row, projecting the wire shape) and must not clone.
/// Produced by the exhaustive [`TerminalOwner::as_ref`].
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
    /// terminal is a 404 on a project address and vice versa, and an id that
    /// matches the wrong owner kind never resolves.
    ///
    /// The match is over the (owner, address) PAIR with no wildcard arm, so a
    /// new owner kind fails to compile here and every route that calls this is
    /// forced through the answer rather than quietly rejecting the new kind.
    pub fn is_at_route(&self, route: TerminalRoute<'_>) -> bool {
        match (self, route) {
            (Self::Session(owner), TerminalRoute::Session(id))
            | (Self::Project(owner), TerminalRoute::Project(id)) => owner == id,
            // A standalone terminal lives at the un-nested address and nowhere
            // else, and no owned terminal is reachable there: the un-nested
            // address names no owner, so serving an owned terminal from it would
            // be a way around the cross-owner rejections above.
            (Self::Standalone, TerminalRoute::Standalone) => true,
            (Self::Session(_), TerminalRoute::Project(_) | TerminalRoute::Standalone)
            | (Self::Project(_), TerminalRoute::Session(_) | TerminalRoute::Standalone)
            | (Self::Standalone, TerminalRoute::Session(_) | TerminalRoute::Project(_)) => false,
        }
    }

    /// Teardown: does deleting the agent session `session_id` close this
    /// terminal? Deleting an agent tears down the terminals spawned in its
    /// worktree; a project terminal is untouched by it, and detaching an agent
    /// closes none of its terminals.
    ///
    /// A STANDALONE terminal answers `false`: it belongs to no agent, and it
    /// ends only when the user closes it or dux shuts down.
    pub fn closed_by_session_delete(&self, session_id: &str) -> bool {
        match self {
            Self::Session(owner) => owner == session_id,
            Self::Project(_) | Self::Standalone => false,
        }
    }

    /// Teardown: does removing the project `project_id` close this terminal?
    /// Removing a project closes the terminals opened at its repo root. A
    /// SESSION-owned terminal answers `false` here on purpose: the project
    /// removal deletes that project's agents, and each agent's own delete is
    /// what closes its terminals, so answering `true` would close them twice.
    ///
    /// A STANDALONE terminal answers `false`: it belongs to no project, and it
    /// ends only when the user closes it or dux shuts down.
    pub(crate) fn closed_by_project_removal(&self, project_id: &str) -> bool {
        match self {
            Self::Project(owner) => owner == project_id,
            Self::Session(_) | Self::Standalone => false,
        }
    }

    /// Placement: does a terminal of this owner sit in a row of the agents
    /// list of its own ([`TerminalRow`])? A project or standalone terminal
    /// does, as one tab of such a row; an agent's terminal sits with its agent
    /// and is never in one.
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
    /// The manual (drag) display position of this terminal within the flat
    /// Terminals section, ascending. Stamped at spawn from a monotonic engine
    /// counter so the default order equals creation order, and rewritten only by
    /// [`crate::engine::Engine::reorder_terminals`]. RUNTIME ONLY: terminals have
    /// no SQLite row, so this is never persisted and resets to creation order on
    /// restart.
    pub sort_order: u64,
    /// Wall-clock spawn time of this terminal. Immutable after spawn. Same type
    /// and representation as [`AgentSession::created_at`], so both surfaces can
    /// compute the same "recently created" order over terminals and agents.
    /// RUNTIME ONLY (memory-only, like the terminal itself).
    pub created_at: DateTime<Utc>,
}

/// A row of the agents list made of project or standalone terminals: one or
/// more shells shown as the row's tabs, all with the row's owner. RUNTIME
/// ONLY, like its terminals: no SQLite row, nothing survives a restart.
///
/// The row is its own thing rather than its first terminal, so its id, its
/// place in the list and who drives it stay the same whichever of its tabs
/// close, the first included. It ends with its last tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRow {
    /// Who every tab of the row belongs to: a project or nothing.
    pub owner: TerminalOwner,
    /// The row's terminals by id, in tab order. The first is the one a surface
    /// names the row after. Never empty while the row is in
    /// [`TerminalRows`].
    pub tabs: Vec<String>,
    /// The row's manual (drag) position among list rows that share a
    /// `list_after` anchor, ascending. Stamped at open from the terminal
    /// counter, like a terminal's `sort_order`, and rewritten only by
    /// [`crate::engine::Engine`]'s global terminal reorder.
    pub sort_order: u64,
    /// The row's manual place in the agents list: right after this agent in
    /// the stored agent order, first when `None`. Runtime only, so the stored
    /// agent order never names a terminal.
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
}
