//! Background-worker events and their domain payloads: the messages a worker
//! sends back to the engine, as plain data.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::{Config, ProviderCommandConfig};
use crate::engine::StatusUpdate;
use crate::ids::TabId;
use crate::model::{AgentSession, ChangedFile, Project, ProjectBranchStatus, ProviderKind};
use crate::pty::PtyClient;

/// Who made one of a project's worktrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeMaker {
    /// dux made it: dux has a record of making it, wherever it lies.
    Dux,
    /// The person made it: outside dux's worktree folder, or inside another
    /// worktree there under a name dux never gave a folder.
    Person,
    /// dux cannot tell who made it.
    Unknown(MakerDoubt),
}

/// Why dux cannot tell who made a worktree, named on the wire in snake case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MakerDoubt {
    /// It lies in dux's worktree folder, where dux may have made it, and dux
    /// has no record of making it.
    InDuxFolder,
    /// The path git records for it leads through a link into or out of dux's
    /// worktree folder.
    ThroughLink,
    /// dux could not read its records of the worktrees it made.
    RecordsUnread,
    /// dux made a worktree at its path once, and the one there now is not the one it made.
    MadeHereOnce,
    /// dux has a record of making a worktree at its path, and its folder could not be read.
    FolderUnread,
}

/// What a worktree's folder is besides a worktree an agent could work in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeCheckout {
    /// The project's own checkout.
    ThisProject,
    /// The checkout of another dux project.
    OtherProject {
        /// That project's name.
        name: String,
    },
    /// The repository's main working tree, the project being at a linked one.
    MainWorkingTree,
}

/// Where a worktree lies against dux's worktree folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeFolder {
    /// In dux's worktree folder for the project listed.
    ProjectFolder,
    /// In dux's worktree folder, under another project's name.
    ElsewhereInDuxFolder,
    /// Outside dux's worktree folder.
    OutsideDuxFolder,
}

/// The agent that works in a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeHolder {
    /// The agent's id.
    pub session_id: String,
    /// The agent's name.
    pub name: String,
}

/// Why no agent may be started in a worktree, the first that applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeUnavailable {
    /// It is the project's own checkout.
    ProjectCheckout,
    /// It is the checkout of another dux project.
    OtherProjectCheckout {
        /// That project's name.
        name: String,
    },
    /// It is the repository's main working tree.
    MainWorkingTree,
    /// An agent works in it already.
    HeldByAgent(WorktreeHolder),
    /// dux made it, but not in its worktree folder for this project.
    OutsideProjectFolder,
    /// dux cannot tell who made it, so it is neither dux's to adopt nor the
    /// person's to run in.
    MakerUnknown(MakerDoubt),
    /// Its folder is gone.
    FolderGone,
    /// It has no branch checked out.
    NoBranch,
}

/// One worktree of a project, as the picker and the worktree manager list it.
#[derive(Clone, Debug)]
pub struct ProjectWorktreeEntry {
    /// Where the worktree is on disk.
    pub path: PathBuf,
    /// The row LABEL: the branch when there is one, else a "detached <sha>"
    /// stand-in.
    pub branch_name: String,
    /// The real branch, `None` for a detached worktree.
    pub branch: Option<String>,
    /// Who made the worktree.
    pub made_by: WorktreeMaker,
    /// The checkout it is, when it is one.
    pub checkout: Option<WorktreeCheckout>,
    /// The agent already working in it, if any.
    pub holder: Option<WorktreeHolder>,
    /// Where it lies against dux's worktree folder.
    pub folder: WorktreeFolder,
    /// The name of the other dux project dux made it for, when dux made it for
    /// one other than the project listed.
    pub made_for_other: Option<String>,
    /// Its folder is gone, or git would prune it.
    pub folder_gone: bool,
    /// `git worktree lock` holds it; dux never moves or removes it anyway.
    pub locked: bool,
}

impl ProjectWorktreeEntry {
    /// Whether the person made the worktree.
    pub fn is_external(&self) -> bool {
        match self.made_by {
            WorktreeMaker::Person => true,
            WorktreeMaker::Dux | WorktreeMaker::Unknown(_) => false,
        }
    }

    /// Why dux cannot tell who made the worktree, or `None` when it can.
    pub fn maker_doubt(&self) -> Option<MakerDoubt> {
        match self.made_by {
            WorktreeMaker::Unknown(doubt) => Some(doubt),
            WorktreeMaker::Dux | WorktreeMaker::Person => None,
        }
    }

    /// Whether this is the project's own checkout.
    pub fn is_project_checkout(&self) -> bool {
        self.checkout == Some(WorktreeCheckout::ThisProject)
    }

    /// The agent already working in this worktree, if any.
    pub fn existing_session_id(&self) -> Option<&str> {
        self.holder
            .as_ref()
            .map(|holder| holder.session_id.as_str())
    }

    /// Why no agent may be started in it, or `None` when one may.
    pub fn unavailable(&self) -> Option<WorktreeUnavailable> {
        if let Some(checkout) = &self.checkout {
            return Some(match checkout {
                WorktreeCheckout::ThisProject => WorktreeUnavailable::ProjectCheckout,
                WorktreeCheckout::OtherProject { name } => {
                    WorktreeUnavailable::OtherProjectCheckout { name: name.clone() }
                }
                WorktreeCheckout::MainWorkingTree => WorktreeUnavailable::MainWorkingTree,
            });
        }
        if let Some(holder) = &self.holder {
            return Some(WorktreeUnavailable::HeldByAgent(holder.clone()));
        }
        // A worktree with no folder has nothing to move or start in, whoever made it.
        if self.folder_gone {
            return Some(WorktreeUnavailable::FolderGone);
        }
        match self.made_by {
            WorktreeMaker::Unknown(doubt) => return Some(WorktreeUnavailable::MakerUnknown(doubt)),
            WorktreeMaker::Dux if self.folder != WorktreeFolder::ProjectFolder => {
                return Some(WorktreeUnavailable::OutsideProjectFolder);
            }
            WorktreeMaker::Dux | WorktreeMaker::Person => {}
        }
        self.branch
            .is_none()
            .then_some(WorktreeUnavailable::NoBranch)
    }

    /// Whether an agent can be started on it.
    pub fn is_selectable(&self) -> bool {
        self.unavailable().is_none()
    }

    /// The worktree's folder name, or its whole path when it has none.
    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|part| part.to_str())
            .map_or_else(|| self.path.display().to_string(), str::to_string)
    }
}

/// A pull request `gh` resolved, with the project it belongs to.
#[derive(Clone, Debug)]
pub struct ResolvedPullRequest {
    /// The project whose repository the pull request is in.
    pub project: Project,
    /// The host the pull request lives on, such as `github.com`.
    pub host: String,
    /// The repository as `owner/repo`.
    pub owner_repo: String,
    /// The pull request's number.
    pub number: u64,
    /// The pull request's title.
    pub title: String,
    /// The pull request's state as `gh` reports it (`OPEN`, `MERGED`, `CLOSED`).
    pub state: String,
    /// The pull request's head branch.
    pub head_ref_name: String,
    /// Caller-supplied display name carried through the resolution: `None` from
    /// the TUI, which prompts afterwards, and `Some(name)` from the web.
    pub custom_name: Option<String>,
    /// Whether the user agreed to a review copy, carried to the create the
    /// lookup hands off to.
    pub review_copy: ReviewCopyConsent,
    /// The id the asking client gave this create, echoed on a refusal's question
    /// so the client can tell it is the answer to that create.
    pub ask_id: Option<String>,
    /// The repository the project's remote names, when the lookup read one: for
    /// an attach, the agent's own repository.
    pub project_remote: Option<crate::git::GitHubRemote>,
}

/// A pull request `gh` resolved for a manual attach; needs no project, so
/// standalone agents share the path.
#[derive(Clone, Debug)]
pub struct ResolvedAttachPullRequest {
    /// The host the pull request lives on, such as `github.com`.
    pub host: String,
    /// The repository as `owner/repo`.
    pub owner_repo: String,
    /// The pull request's number.
    pub number: u64,
    /// The pull request's title.
    pub title: String,
    /// The pull request's state as `gh` reports it (`OPEN`, `MERGED`, `CLOSED`).
    pub state: String,
    /// The project's own remote, when the attach target belongs to a project.
    pub project_remote: Option<crate::git::GitHubRemote>,
}

/// Whether the user agreed that an agent from a pull request may be made on a
/// review copy of it: a dux branch a push lands on instead of the pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ReviewCopyConsent {
    /// Nobody agreed: a create that needs a copy is refused and asks.
    #[default]
    Withheld,
    /// Nobody agreed, and the request came from the command line, which agrees
    /// with a flag instead of a box: the refusal names the flag.
    WithheldByFlag,
    /// Agreed without being shown a warning, as the command line's flag does.
    Blanket,
    /// Agreed after being shown the warning identified by this text, which covers
    /// a copy for that reason under that name and nothing else.
    Warned(String),
    /// Agreed before the copy's name could be known, after being shown a warning
    /// of this reason; covers that reason under any name, and nothing for another.
    Reason(Box<ShownReason>),
}

/// The warning an agreement given before the project existed was given for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownReason {
    /// The word the warning's reason began with.
    pub kind: String,
    /// The branch the copy would be made on, when the warning named one; an
    /// agreement that names none covers the reason under any name.
    pub branch: Option<String>,
}

/// What a surface sent about a review copy, before the warning it was shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReviewCopyAnswer {
    /// Whether the box was ticked or the flag given.
    pub agreed: bool,
    /// Whether the answer came from the command line, which agrees with a
    /// flag instead of a box.
    pub by_flag: bool,
}

impl ReviewCopyConsent {
    /// Read the fields every surface sends: the answer, and the identifier of
    /// the warning the user was shown.
    pub(crate) fn from_request(answer: ReviewCopyAnswer, warned: Option<String>) -> Self {
        match (answer.agreed, warned) {
            (false, _) if answer.by_flag => Self::WithheldByFlag,
            (false, _) => Self::Withheld,
            (true, None) => Self::Blanket,
            (true, Some(warned)) => Self::Warned(warned),
        }
    }

    /// [`Self::from_request`] for an agreement given before the project
    /// existed, which names the reason it was shown rather than a full warning.
    pub(crate) fn from_upfront(
        answer: ReviewCopyAnswer,
        reason: Option<String>,
        branch: Option<String>,
    ) -> Self {
        match (answer.agreed, reason) {
            (true, Some(kind)) => Self::Reason(Box::new(ShownReason { kind, branch })),
            _ => Self::from_request(answer, None),
        }
    }

    /// Whether this agreement covers the copy described by `warned`.
    pub fn covers(&self, warned: &str) -> bool {
        match self {
            Self::Withheld | Self::WithheldByFlag => false,
            Self::Blanket => true,
            Self::Warned(seen) => seen == warned,
            Self::Reason(shown) => {
                // `reason:#number:copy:detail`
                let mut parts = warned.split(':');
                parts.next() == Some(shown.kind.as_str())
                    && shown
                        .branch
                        .as_deref()
                        .is_none_or(|branch| parts.nth(1) == Some(branch))
            }
        }
    }

    /// Whether this agreement covers the copy on `copy_branch` for `kind`
    /// that a warning shown now would describe.
    pub(crate) fn covers_shown(&self, kind: &str, copy_branch: &str) -> bool {
        match self {
            Self::Withheld | Self::WithheldByFlag | Self::Warned(_) => false,
            Self::Blanket => true,
            Self::Reason(shown) => {
                shown.kind == kind && shown.branch.as_deref().is_none_or(|b| b == copy_branch)
            }
        }
    }
}

/// A parsed PR-lookup target: the `host/owner_repo` the PR belongs to and its
/// number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PullRequestLookup {
    pub host: String,
    pub owner_repo: String,
    pub number: u64,
}

/// How sure dux is that a checkout is not on its repository's default branch.
#[derive(Clone, Debug)]
pub enum BranchWarningKind {
    /// We resolved `origin/HEAD` and know the default branch for certain.
    Known {
        /// The repository's default branch, as `origin/HEAD` names it.
        default_branch: String,
    },
    /// `origin/HEAD` unavailable; current branch is not `main` or `master`.
    Heuristic,
}

/// What to do once a checkout found on a non-default branch has been switched.
#[derive(Clone, Debug)]
pub enum NonDefaultBranchAction {
    /// Register the folder as a project.
    AddProject {
        /// The folder to register.
        path: String,
        /// The project's display name.
        name: String,
        /// The branch the project leads with.
        leading_branch: String,
    },
    /// Switch an existing project's checkout to its default branch.
    CheckoutProjectDefault {
        /// The project whose checkout is switched.
        project: Project,
    },
}

impl NonDefaultBranchAction {
    /// The folder the switch runs in.
    pub fn repo_path(&self) -> &str {
        match self {
            Self::AddProject { path, .. } => path,
            Self::CheckoutProjectDefault { project } => &project.path,
        }
    }
}

/// Payload for the "create an empty initial commit, then register the project"
/// flow: the repo's current `branch`, distinct from its resolved `leading_branch`.
#[derive(Clone, Debug)]
pub struct InitialCommitAdd {
    /// The folder to register as a project.
    pub path: String,
    /// The project's display name.
    pub name: String,
    /// The branch HEAD points at (unborn now; the commit lands on it).
    pub branch: String,
    /// The resolved leading branch to persist for the project.
    pub leading_branch: String,
    /// Set by dispatch: this add runs `git init` first (the adopt-a-folder
    /// flow), so the completion messages can say so.
    pub initialized_repo: bool,
    /// Set by the worker after a successful starter-.gitignore seed.
    pub seeded_gitignore: bool,
    /// Set by the worker when seeding failed non-fatally; surfaced as a
    /// persistent warning alongside the success final.
    pub seed_warning: Option<String>,
}

/// What a project checkout is on, read before the New Agent prompt opens.
#[derive(Clone, Debug)]
pub struct CreateAgentBranchInspection {
    /// The branch the checkout has checked out.
    pub current_branch: String,
    /// The branch the project leads with.
    pub leading_branch: String,
    /// What the prompt says under its ticked copy box when a create would start the agent
    /// from the local branch, behind origin, to copy the checkout's uncommitted changes;
    /// see [`crate::agent_job::copy_start_warning`].
    pub copy_start_warning: Option<crate::prose::Prose>,
}

/// One process in a sampled process tree.
#[derive(Clone, Debug)]
pub struct ProcessInfo {
    /// The process's name.
    pub name: String,
    /// The process id.
    pub pid: u32,
    /// CPU use over the sample window, as a percentage of the whole machine (100 is every core fully busy).
    pub cpu_percent: f32,
    /// Resident memory, in bytes.
    pub rss_bytes: u64,
    /// True for the entry that is the row's root process rather than a
    /// subprocess, so a breakdown that includes it visibly sums to the row's total.
    pub is_root: bool,
}

/// What a resource row describes, so a surface can join a sampled row to its
/// spine entity (and pin dux and total rows) without parsing the label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    /// dux itself.
    Dux,
    /// One agent tab's provider process, keyed by that tab's own id (the first
    /// tab included).
    Agent,
    /// One companion terminal.
    Terminal,
    /// The synthetic sum row.
    Total,
}

/// A process tree the resource monitor should sample, with the identity the
/// caller already had when it picked the target.
#[derive(Clone, Debug)]
pub struct ResourceTarget {
    /// The spine id: a tab id for [`ResourceKind::Agent`], a terminal id for
    /// [`ResourceKind::Terminal`].
    pub id: String,
    pub(crate) kind: ResourceKind,
    /// Human-readable description for display, not an identifier to parse.
    pub label: String,
    /// Root of the process tree to aggregate.
    pub pid: u32,
}

/// One row of the resource monitor: a process tree and what it uses.
#[derive(Clone, Debug)]
pub struct ResourceStats {
    /// The spine id this row was sampled for, or `None` for the dux and total
    /// rows, which describe no single spine entity.
    pub id: Option<String>,
    /// What the row describes.
    pub kind: ResourceKind,
    /// Human-readable description for display, not an identifier to parse.
    pub label: String,
    /// The root process id, or `None` for a row with no single process.
    pub pid: Option<u32>,
    /// CPU use of the whole tree, as a percentage of the whole machine (100 is every core fully busy).
    pub cpu_percent: f32,
    /// Resident memory of the whole tree, in bytes.
    pub rss_bytes: u64,
    /// How many processes the tree holds.
    pub process_count: usize,
    /// The tree's processes, the root included.
    pub children: Vec<ProcessInfo>,
}

impl ResourceStats {
    /// Whether the breakdown carries anything beyond the row itself, so a
    /// surface offers an expand: `children` always holds the root, hence `> 1`.
    pub fn has_breakdown(&self) -> bool {
        self.children.len() > 1
    }
}

/// One row of the project folder browser.
#[derive(Clone, Debug)]
pub struct BrowserEntry {
    /// The directory the row opens.
    pub path: PathBuf,
    /// The row's label.
    pub label: String,
    /// Whether the directory is a git repository.
    pub is_git_repo: bool,
    /// True only for the synthetic parent-directory ("../") row at the top of
    /// the listing; consumers use it rather than matching the label.
    pub is_parent: bool,
}

/// The pull request a freshly created agent is pinned to, as a manual attach
/// would pin it: only a fresh copy carries one, since its branch is not the PR's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestPin {
    pub(crate) host: String,
    pub(crate) owner_repo: String,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) state: String,
    /// The pull request's own branch, which is checked out elsewhere; named in
    /// the sentence that says where a push from the copy goes.
    pub(crate) busy_branch: String,
    /// The copy's own branch, where a push from it goes.
    pub(crate) new_branch: String,
}

/// Why an agent launch runs, and what its completion has to report.
#[derive(Clone, Debug)]
pub enum AgentLaunchKind {
    /// The first launch of a newly created agent.
    Create {
        /// The create's success line.
        status_message: crate::status_text::StatusText,
        /// The success line is a warning rather than an info: it carries
        /// something the user must act on, such as a fresh copy missing commits.
        status_warns: bool,
        /// What the create's notes said, on their own, so a create whose startup
        /// command fails can still say them; `None` when there were none.
        status_notes: Option<Box<crate::status_text::StatusText>>,
        /// A pull request to pin the new agent to once it is committed.
        pull_request_pin: Option<Box<PullRequestPin>>,
        /// The project repository the create made its worktree in.
        repo_path: String,
        /// Whether this create made the worktree, so a failure removes it.
        owns_worktree: bool,
        /// How the project's startup command ran, when it ran.
        startup_result: Option<Box<crate::startup::StartupCommandResult>>,
        /// Opaque correlation id of the shared create-agent `HandlerStatusOp`
        /// (see `Engine::pending_create_ops`), threaded through to its final.
        status_op_id: String,
        /// The agent's birth branch as git had it right after the create: the
        /// identity of the ref when dux made it, and where it points.
        birth_identity: Option<Box<crate::branch_history::SeenBranch>>,
    },
    /// A relaunch of a detached agent.
    Reconnect {
        /// The line the relaunch reports.
        status_message: crate::status_text::StatusText,
    },
    /// A relaunch that stops the running provider first and starts fresh.
    ForceReconnect {
        /// The line the relaunch reports.
        status_message: crate::status_text::StatusText,
    },
    /// A fresh launch after a resume did not come up.
    ResumeFallback {
        /// The line the relaunch reports.
        status_message: crate::status_text::StatusText,
    },
    /// A launch of an agent reopened at startup.
    StartupAutoReopen,
    /// An extra-tab launch; whether it resumes is decided per provider by
    /// `Engine::tab_resume_decision`, like every other launch path.
    Tab {
        /// Whether the tab was created just now, so a failed first spawn
        /// removes its row.
        is_fresh: bool,
        /// The line the launch reports.
        status_message: crate::status_text::StatusText,
    },
}

impl AgentLaunchKind {
    /// Whether the launch brings an agent back to a folder it ran in before,
    /// rather than starting a new agent or one more tab.
    pub(crate) fn comes_back(&self) -> bool {
        match self {
            Self::Reconnect { .. } | Self::ForceReconnect { .. } | Self::StartupAutoReopen => true,
            Self::Create { .. } | Self::ResumeFallback { .. } | Self::Tab { .. } => false,
        }
    }

    /// Say `status_message` when the launch is done, in a kind that has one.
    pub(crate) fn replace_status_message(
        &mut self,
        status_message: crate::status_text::StatusText,
    ) {
        match self {
            Self::Reconnect {
                status_message: said,
            }
            | Self::ForceReconnect {
                status_message: said,
            }
            | Self::ResumeFallback {
                status_message: said,
            }
            | Self::Tab {
                status_message: said,
                ..
            }
            | Self::Create {
                status_message: said,
                ..
            } => *said = status_message,
            Self::StartupAutoReopen => {}
        }
    }
}

/// Everything a launch worker needs to spawn one tab's provider.
#[derive(Clone, Debug)]
pub struct AgentLaunchRequest {
    /// The agent the tab belongs to.
    pub session: AgentSession,
    /// The tab this launch belongs to and the key its PTY / runtime state is
    /// tracked under; typed as a [`TabId`] so a site cannot reach for `session.id`.
    pub tab_id: TabId,
    /// The effective provider for this tab. Equals `session.provider` for the
    /// session-slot tab; may differ for an extra tab that was retargeted.
    pub provider: ProviderKind,
    /// Unconfigured provider name replaced by [`Self::provider`] on launch.
    pub replaced_missing_provider: Option<String>,
    /// The command and arguments to run.
    pub provider_config: ProviderCommandConfig,
    /// The environment the provider runs with.
    pub env: Vec<(String, String)>,
    /// The project's variables an agent in the person's worktree runs with
    /// only once git, in the launch's own work, confirms its folder is the
    /// project's worktree; `None` when `env` is the whole answer.
    pub project_env: Option<Box<ProjectEnvGate>>,
    /// The terminal identity (env add/remove) applied at spawn; empty for
    /// `terminal_identity = "none"`.
    pub identity: crate::term_identity::TerminalIdentity,
    /// Which of dux's own variables the provider inherits.
    pub agent_environment: crate::agent_environment::AgentEnvironment,
    /// Whether the provider continues its previous conversation.
    pub resume: bool,
    /// How the launch starts its conversation, with dux's own arguments and
    /// variables for it.
    pub plan: LaunchPlan,
    /// The terminal size to spawn at, as rows and columns.
    pub pty_size: (u16, u16),
    /// How many lines of scrollback the terminal keeps.
    pub scrollback_lines: usize,
    /// Why the launch runs.
    pub kind: AgentLaunchKind,
    /// TUI-only landing hint: `true` when a fullscreen-seeking gesture started the
    /// launch; every other launch lands focused-but-minimized.
    pub wants_fullscreen: bool,
    /// Which surfaces withhold this launch's completion message: a relaunch that
    /// streams into its pane confirms nothing.
    pub status_quiet: crate::statusline::QuietSurfaces,
}

/// The environment with a project's variables, which a launch gives its
/// agent only once git has confirmed the agent's folder is the project's
/// worktree; until then the launch's own environment is the global one alone.
#[derive(Clone, Debug)]
pub struct ProjectEnvGate {
    /// What git must find at the agent's folder.
    pub check: crate::engine::FolderCheck,
    /// The global variables with the project's overlaid, or the refusal
    /// naming the one that cannot be resolved.
    pub env: Result<Vec<(String, String)>, crate::status_text::StatusText>,
    /// The project's name, for the sentence when its variables are held back.
    pub project: String,
}

/// How one launch starts its tab's conversation, decided by
/// `Engine::tab_resume_decision`.
#[derive(Clone, Debug)]
pub struct LaunchPlan {
    /// The decision.
    pub start: crate::conversation::TabStart,
    /// The CLI whose command line dux builds; `None` for an untracked provider.
    pub cli: Option<crate::known_cli::KnownCli>,
    /// This launch, among every launch of this dux.
    pub launch_id: u64,
    /// The launch's report secret; empty for an untracked provider.
    pub secret: String,
    /// dux's arguments, after the person's own.
    pub args: Vec<String>,
    /// dux's variables, applied after every other.
    pub env: Vec<(String, String)>,
    /// What the launch was asked to start as, which a start decided again
    /// is decided from.
    pub asked: (crate::model::ConversationStart, crate::engine::ResumeStart),
    /// Set while the decision waits for the provider's CLI, the folders of agents that may
    /// share this one, or Codex's files: what was asked for, decided again once it knows.
    pub awaiting: Option<(crate::model::ConversationStart, crate::engine::ResumeStart)>,
    /// Set when the launch's status sentence is worded from its start, so a
    /// start decided again is worded again.
    pub words_start: Option<StartWording>,
    /// Set by the launch's worker when the CLI says the conversation the launch
    /// was to reopen does not exist, so nothing started.
    pub conversation_missing: Option<crate::conversation::MissingWording>,
    /// How the launch starts when its worker finds that the CLI cannot be tracked
    /// after all, as the decision for an untracked provider says.
    pub untracked: crate::model::ConversationStart,
    /// Why [`Self::untracked`] starts new where the launch would continue, when
    /// another agent in the folder is the reason: the note an untracked start says.
    pub untracked_note: Option<crate::prose::Prose>,
}

/// Whose sentence a launch worded from its start says.
#[derive(Clone, Debug)]
pub enum StartWording {
    /// The agent's, for its first tab, with the sentences said after it.
    Agent {
        /// What the launch says after its start's sentence.
        after: crate::status_text::StatusText,
    },
    /// The tab's, for an extra tab.
    Tab,
}

impl StartWording {
    /// The agent's sentence, with nothing after it.
    pub fn agent() -> Self {
        Self::Agent {
            after: crate::status_text::StatusText::default(),
        }
    }
}

impl LaunchPlan {
    /// The plan of a launch whose provider is not tracked: its `args`, and its
    /// `resume_args` when `start` resumes.
    pub fn as_today(start: crate::model::ConversationStart) -> Self {
        Self {
            start: crate::conversation::TabStart::AsToday(start),
            cli: None,
            launch_id: 0,
            secret: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            asked: (start, crate::engine::ResumeStart::Eligible),
            awaiting: None,
            words_start: None,
            conversation_missing: None,
            untracked: start,
            untracked_note: None,
        }
    }

    /// The arguments the CLI runs with: the person's `args`, then the resume
    /// arguments, dux's own, or both, as the decision says.
    pub fn launch_args(&self, config: &ProviderCommandConfig) -> Vec<String> {
        use crate::conversation::TabStart;
        match &self.start {
            TabStart::AsToday(start) => config.interactive_args(*start),
            TabStart::ContinueOnce => {
                // dux's arguments come before the "continue", which may be a
                // subcommand such as Codex's `resume --last`.
                let mut args = config.args.clone();
                args.extend(self.args.iter().cloned());
                args.extend(config.resume_args.iter().flatten().cloned());
                args
            }
            TabStart::New(_) | TabStart::Reopen(_) | TabStart::Blocked(_) => {
                let mut args = config.args.clone();
                args.extend(self.args.iter().cloned());
                args
            }
        }
    }

    /// Whether the launch's output is read for conversation reports.
    pub fn reads_reports(&self) -> bool {
        self.reports_of().is_some()
    }

    /// The CLI whose conversation reports the launch's output is read for.
    pub fn reports_of(&self) -> Option<crate::known_cli::KnownCli> {
        self.cli.filter(|_| self.start.is_tracked())
    }
}

impl AgentLaunchRequest {
    /// Run this launch as one of a provider dux does not track, started as its
    /// plan's [`LaunchPlan::untracked`] says; the plan keeps its launch's id.
    pub(crate) fn run_untracked(&mut self) {
        let plan = &self.plan;
        self.plan = LaunchPlan {
            launch_id: plan.launch_id,
            asked: plan.asked,
            words_start: plan.words_start.clone(),
            untracked_note: plan.untracked_note.clone(),
            ..LaunchPlan::as_today(plan.untracked)
        };
        self.resume = self.plan.start.is_resume();
    }

    /// Withhold this launch's completion message from the named surfaces.
    #[must_use]
    pub fn quiet_status_on(mut self, quiet_on: crate::statusline::QuietSurfaces) -> Self {
        self.status_quiet = quiet_on;
        self
    }
}

/// A launch whose provider came up, with the client attached to it.
pub struct AgentLaunchReadyData {
    /// The launch that ran.
    pub request: AgentLaunchRequest,
    /// The running provider's terminal.
    pub client: PtyClient,
    /// The spawn's ticket, kept until the engine has registered the new
    /// session (see [`crate::process_sessions::SpawnGate`]).
    pub spawn_ticket: Option<crate::process_sessions::SpawnTicket>,
    /// Why the launch started with the global environment variables only,
    /// told once the engine keeps it; `None` when nothing was held back.
    pub held_back: Option<crate::prose::Prose>,
}

impl std::fmt::Debug for AgentLaunchReadyData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentLaunchReadyData")
            .field("request", &self.request)
            .field("spawn_ticket", &self.spawn_ticket)
            .field("held_back", &self.held_back)
            .finish_non_exhaustive()
    }
}

/// A launch whose provider could not be spawned.
#[derive(Clone, Debug)]
pub struct AgentLaunchFailedData {
    /// The launch that ran.
    pub request: AgentLaunchRequest,
    /// Why the spawn failed.
    pub message: crate::status_text::StatusText,
}

/// A managed agent and the folder it works in, carried on a pull request create
/// so the job can name the agent that already holds the PR's code.
#[derive(Clone, Debug)]
pub struct AgentAtWorktree {
    pub(crate) name: String,
    pub(crate) worktree_path: PathBuf,
}

/// A managed agent's working copy, as a standalone create compares its folder
/// with it.
#[derive(Clone, Debug)]
pub struct WorkingCopy {
    /// The folder, as the agent writes it.
    pub directory: String,
    /// The agent's name, which a refusal names.
    pub agent_label: String,
}

/// A request to create an agent, by where its working copy comes from.
#[derive(Clone, Debug)]
pub enum CreateAgentRequest {
    /// A new worktree in a project, on a new or existing branch.
    NewProject {
        /// The project the agent is created in.
        project: Project,
        /// The agent's name, or `None` for a generated one.
        custom_name: Option<String>,
        /// Attach to a branch of the agent's name that already exists.
        use_existing_branch: bool,
        /// Pull the project's checkout before branching from it.
        pull_before_create: bool,
        /// Copy the checkout's uncommitted changes into the new worktree.
        copy_uncommitted_changes: bool,
        /// Set for the first agent of a clone dux just made: the agent starts a
        /// fresh branch, and a failed create says what the clone did.
        cloned: Option<crate::clone_project::ClonedFor>,
    },
    /// A new worktree on a pull request's code.
    PullRequest {
        /// The project the pull request belongs to.
        project: Project,
        /// The host the pull request lives on.
        host: String,
        /// The repository as `owner/repo`.
        owner_repo: String,
        /// The pull request's number.
        number: u64,
        /// The pull request's title.
        title: String,
        /// The pull request's state as `gh` reports it.
        state: String,
        /// The pull request's head branch.
        head_branch: String,
        /// The agent's name, or `None` for one named after the branch.
        custom_name: Option<String>,
        /// Attach to a branch of that name that already exists.
        use_existing_branch: bool,
        /// Whether the user agreed to a review copy. Without it a create that
        /// needs one creates nothing and asks.
        review_copy: ReviewCopyConsent,
        /// The asking client's id for this create; see
        /// [`ResolvedPullRequest::ask_id`].
        ask_id: Option<String>,
        /// Every managed agent of the project when the create is dispatched, so
        /// the job can tell a branch held by an agent from one held by anything else.
        agents: Vec<AgentAtWorktree>,
        /// Set for the first agent of a clone dux just made, so a failed create
        /// says what the clone already did; every other create leaves it empty.
        cloned: Option<crate::clone_project::ClonedFor>,
    },
    /// A new worktree branched from another agent's branch.
    ForkSession {
        /// The project both agents belong to.
        project: Project,
        /// The agent forked from.
        source_session: Box<AgentSession>,
        /// The forked agent's display name.
        source_label: String,
        /// The new agent's name, or `None` for a generated one.
        custom_name: Option<String>,
    },
    /// An agent adopting a dux-managed worktree no agent holds.
    ExistingManagedWorktree {
        /// The project the worktree belongs to.
        project: Project,
        /// The worktree adopted.
        worktree_path: PathBuf,
        /// The branch the worktree is on.
        branch_name: String,
        /// The agent's name, or `None` for one named after the branch.
        custom_name: Option<String>,
    },
    /// An agent in a worktree of the project that the person made, run in
    /// place: nothing is created, copied or run in it first.
    ExternalWorktree {
        /// The project the worktree belongs to.
        project: Project,
        /// The worktree.
        worktree_path: PathBuf,
        /// The branch the listing saw it on; the create reads it again.
        branch_name: String,
        /// The agent's name, or `None` for one named after the branch.
        custom_name: Option<String>,
        /// Every agent when the create is dispatched, filled in by the engine,
        /// so the create refuses a worktree one of them works in.
        agents: Vec<AgentSession>,
        /// Every project when the create is dispatched, filled in by the
        /// engine, so the create refuses another project's checkout.
        projects: Vec<Project>,
    },
    /// A standalone agent: run the provider in a folder the user already has. It
    /// carries no project and provisions nothing, so a failure rolls back nothing.
    Standalone {
        /// The folder to run in, exactly as the user chose it. Never created,
        /// moved or removed by dux.
        folder: PathBuf,
        /// The agent's display name, already resolved and guaranteed non-empty
        /// by [`crate::git::standalone_agent_title`].
        title: String,
        /// The provider to launch. Resolved at dispatch, from the request's
        /// optional override or the global default.
        provider: ProviderKind,
        /// The managed agents' working copies, which the create refuses `folder`
        /// to once it has asked where `folder` leads.
        working_copies: Vec<WorkingCopy>,
    },
    /// A standalone agent in a new folder dux creates inside `root`, named after
    /// the agent; a launch that fails removes the folder while it is still empty.
    StandaloneInNewFolder {
        /// The folder the new folder is created in.
        root: PathBuf,
        /// The agent's name, already checked against the agent-name rules.
        /// The folder is named after it.
        title: String,
        /// The provider to launch.
        provider: ProviderKind,
    },
}

impl CreateAgentRequest {
    /// The person's own worktree the agent is to work in, or `None` for every
    /// other create.
    pub fn persons_worktree(&self) -> Option<&std::path::Path> {
        match self {
            Self::ExternalWorktree { worktree_path, .. } => Some(worktree_path),
            Self::NewProject { .. }
            | Self::PullRequest { .. }
            | Self::ForkSession { .. }
            | Self::ExistingManagedWorktree { .. }
            | Self::Standalone { .. }
            | Self::StandaloneInNewFolder { .. } => None,
        }
    }

    /// The branches a failure of this create deletes, as the request names
    /// them: the branch it makes, or none when it makes none; `None` when the
    /// create picks the branch's name or whether it makes one.
    pub(crate) fn branches_a_failure_deletes(&self) -> Option<Vec<String>> {
        match self {
            Self::NewProject {
                custom_name: Some(name),
                use_existing_branch: false,
                ..
            }
            | Self::ForkSession {
                custom_name: Some(name),
                ..
            } => Some(vec![name.clone()]),
            Self::NewProject {
                custom_name: None,
                use_existing_branch: false,
                ..
            }
            | Self::PullRequest { .. } => None,
            Self::NewProject {
                use_existing_branch: true,
                ..
            }
            | Self::ForkSession {
                custom_name: None, ..
            }
            | Self::ExistingManagedWorktree { .. }
            | Self::ExternalWorktree { .. }
            | Self::Standalone { .. }
            | Self::StandaloneInNewFolder { .. } => Some(Vec::new()),
        }
    }

    /// Test builds only: the folders the request's create runs git in or writes with
    /// git: the project's repository, the worktree it adopts or, when it makes one,
    /// `worktrees_root`, which it makes the worktree under, and for a fork the source
    /// agent's worktree.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn git_folders<'a>(
        &'a self,
        worktrees_root: &'a std::path::Path,
    ) -> Vec<&'a std::path::Path> {
        match self {
            Self::NewProject { project, .. } | Self::PullRequest { project, .. } => {
                vec![std::path::Path::new(&project.path), worktrees_root]
            }
            Self::ForkSession {
                project,
                source_session,
                ..
            } => {
                let mut folders = vec![std::path::Path::new(&project.path), worktrees_root];
                folders.extend(
                    source_session
                        .workspace
                        .project_worktree()
                        .map(|worktree| std::path::Path::new(worktree.worktree_path)),
                );
                folders
            }
            Self::ExistingManagedWorktree {
                project,
                worktree_path,
                ..
            }
            | Self::ExternalWorktree {
                project,
                worktree_path,
                ..
            } => vec![std::path::Path::new(&project.path), worktree_path],
            Self::Standalone { .. } | Self::StandaloneInNewFolder { .. } => Vec::new(),
        }
    }

    /// The project id this request belongs to, or `None` for a standalone agent,
    /// which belongs to no project.
    pub fn project_id(&self) -> Option<&str> {
        match self {
            Self::NewProject { project, .. }
            | Self::PullRequest { project, .. }
            | Self::ForkSession { project, .. }
            | Self::ExistingManagedWorktree { project, .. }
            | Self::ExternalWorktree { project, .. } => Some(&project.id),
            Self::Standalone { .. } | Self::StandaloneInNewFolder { .. } => None,
        }
    }

    /// The provider this request starts, after `config` replaces one that is
    /// no longer configured with the global default, the way the create does:
    /// a fork starts its source agent's provider and every other request its
    /// project's, or its own for a standalone agent.
    pub fn launch_provider(&self, config: &crate::config::Config) -> crate::model::ProviderKind {
        let named = match self {
            Self::NewProject { project, .. }
            | Self::PullRequest { project, .. }
            | Self::ExistingManagedWorktree { project, .. }
            | Self::ExternalWorktree { project, .. } => &project.default_provider,
            Self::ForkSession { source_session, .. } => &source_session.provider,
            Self::Standalone { provider, .. } | Self::StandaloneInNewFolder { provider, .. } => {
                provider
            }
        };
        crate::config::resolve_provider(config, named).provider
    }
}

/// Whether a worktree has a branch checked out, as branch sync read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchCheckout {
    /// HEAD names a branch.
    OnBranch,
    /// HEAD names no branch: a detached checkout, or a rebase or a bisect in
    /// progress.
    NoBranch,
}

/// A message a background worker sends back to the engine.
#[derive(Debug)]
pub enum WorkerEvent {
    /// Status update delivered via the worker channel so it stays FIFO with
    /// the completion event of the operation it announces.
    CommandWorkerStarted(StatusUpdate),
    /// A recreate of an agent's working copy finished, however it ended: the
    /// recreate's only completion.
    WorkingCopyRecreated {
        /// The agent whose working copy was recreated.
        session_id: String,
        /// The identity of the folder the checkout made, read on the worker; `None`
        /// when it failed or the folder could not be read.
        identity: Option<crate::leftover_folders::FolderIdentity>,
        /// The branch arm the checkout took, or the sentence explaining what
        /// stopped it. The in-flight guard is released either way.
        outcome: Result<crate::working_copy::RecreatedBranch, String>,
        /// When the checkout ended: a success is a look that found the folder there.
        finished: std::time::Instant,
    },
    /// A status a background poller produced, delivered through the worker lane so
    /// it reaches whichever surface is draining rather than only its producer.
    PollerStatus(StatusUpdate),
    /// A background poller's warning is over: take down the status standing on
    /// this key, quietly, on whichever surface is draining.
    PollerStatusWithdrawn(String),
    /// A sentence to say once under `name`, kept until a surface shows it and
    /// never raised again after.
    SayOnce {
        /// What the database records it as said under.
        name: String,
        /// What the person is told.
        sentence: crate::prose::Prose,
    },
    /// A warning to say once under `name` while this dux runs, kept until a
    /// surface shows it.
    WarnThisRun {
        /// What this run knows it as.
        name: String,
        /// What the person is told.
        sentence: crate::prose::Prose,
    },
    /// Branch sync found an agent's worktree with no branch checked out, or found
    /// one checked out again; sent when the answer changes, not on every pass.
    BranchCheckoutChanged {
        /// The agent whose worktree was read.
        session_id: String,
        /// Whether a branch is checked out there now.
        checkout: BranchCheckout,
    },
    /// A progress update emitted while an agent is being created/forked/attached,
    /// carrying the op id it reports under.
    CreateAgentProgress {
        /// The create op the update belongs to.
        status_op_id: String,
        /// What the create is doing now.
        message: crate::status_text::StatusText,
    },
    /// A create stopped before its agent existed.
    CreateAgentFailed {
        /// The create op that failed.
        status_op_id: String,
        /// Why the create failed.
        message: crate::status_text::StatusText,
        /// The name the create had settled on when it failed, or `None` when it
        /// had not settled one (a review copy is named differently from the ask).
        attempted_name: Option<String>,
    },
    /// A provider launch came up.
    AgentLaunchReady(Box<AgentLaunchReadyData>),
    /// A provider launch could not be spawned.
    AgentLaunchFailed(Box<AgentLaunchFailedData>),
    /// A changed-files listing was computed for the watched worktree.
    ChangedFilesReady {
        /// The computed (staged, unstaged) lists, or the message git failed with:
        /// an error is not the same fact as a clean worktree.
        outcome: Result<(Vec<ChangedFile>, Vec<ChangedFile>), String>,
        /// The worktree these lists were computed for; a stale poll is dropped by
        /// its read number rather than overwriting the current session's files.
        worktree: PathBuf,
        /// The read number taken as it started (see
        /// [`crate::engine::ChangedFilesRefreshQueue`]); an older read is dropped.
        read: u64,
    },
    /// A standalone agent's folder was classified: the engine stores the verdict
    /// and matches the changes watch to it.
    FolderRepoStatusReady {
        /// The standalone agent whose folder was classified.
        session_id: String,
        /// What the folder is.
        status: crate::git::FolderRepoStatus,
        /// When the look that found it began: a verdict from a look older than
        /// the one behind the verdict held is dropped.
        looked: std::time::Instant,
        /// The engine's probe this answers; `None` for every other look.
        probe: Option<crate::engine::ProbeToken>,
    },
    /// Where an agent's folder leads, sent by the folder probe before it asks
    /// git about the folder.
    RealFolderFound {
        /// The folder as the agent's record writes it.
        written: String,
        /// Where that spelling leads.
        lead: crate::engine::FolderLead,
    },
    /// A start whose decision waits may go ahead now: dux stopped waiting for
    /// a folder that did not answer.
    WaitingStartsDue,
    /// The changed-files poller found something again at the watched agent's folder, which
    /// the engine holds missing.
    WatchedFolderBack {
        /// The agent whose folder it is.
        session_id: String,
    },
    /// A folder dux went on without has answered.
    StartFolderAnswered(crate::engine::StartFolderAnswer),
    /// The repository an agent's checkout names as its `origin`, read without
    /// asking GitHub.
    CheckoutRepositoryRead {
        /// The agent whose checkout was read.
        session_id: String,
        /// The host and `owner/repo` the `origin` address names, or `None`
        /// when there is no `origin` or its address is not `host/owner/repo`.
        remote: Option<crate::git::GitHubRemote>,
    },
    /// Questions about the programs in a worktree were answered, the worktree
    /// is being removed, or its project left dux: every surface closes them.
    StopProgramsSettled(crate::folder_programs::Settle),
    /// A `spawn_status_op` worker finished and carried back its resolved final
    /// (the success/failure message or a clear, already keyed).
    StatusOpCompleted {
        /// The final to show.
        resolved: crate::engine::ResolvedFinal,
    },
    /// A followed config save's limit ran out with the write still running.
    ConfigSaveStalled {
        /// The key of the busy that follows it.
        key: String,
    },
    /// A config save followed after its caller stopped waiting has ended.
    ConfigSaveEnded {
        /// The key of the busy that follows it.
        key: String,
        /// How the write ended.
        result: Result<(), String>,
    },
    /// A worker changed a worktree's files (a discard) and has sent its final:
    /// the changed-files listing is read again.
    WorktreeFilesChanged,
    /// A pull of a project checkout or an agent's worktree finished.
    PullCompleted {
        /// The repository pulled.
        repo_path: String,
        /// What was pulled.
        target: PullTarget,
        /// How the pull ended, or git's error.
        result: Result<PullOutcome, String>,
        /// The status final resolved by the dispatch-site `StatusOp`, already keyed;
        /// the handler uses `result` for domain mutations and emits this to the user.
        status: crate::engine::ResolvedFinal,
    },
    /// A folder browser listing was read.
    BrowserEntriesReady {
        /// The directory listed.
        dir: PathBuf,
        /// Its rows, or the sentence saying why it could not be listed.
        entries: Result<Vec<BrowserEntry>, String>,
    },
    /// A project's worktrees were listed for the adopt picker.
    ProjectWorktreesReady {
        /// The project listed.
        project_id: String,
        /// The worktrees, or why they could not be listed.
        result: Result<Vec<ProjectWorktreeEntry>, String>,
        /// Correlation id for a TUI `HandlerStatusOp` resolved in the completion
        /// handler; `None` for callers that don't drive a handler-resolved status.
        status_op_id: Option<String>,
    },
    /// The worktree manager's listing (managed worktrees plus dirtiness), distinct
    /// from `ProjectWorktreesReady`, which feeds the adopt picker.
    ManageableWorktreesReady {
        /// The project listed.
        project_id: String,
        /// The managed worktrees, or why they could not be listed.
        result: Result<Vec<crate::worktree_manager::ManagedWorktree>, String>,
        /// The left-over folders recorded for the project (empty when the
        /// worktrees could not be listed).
        leftovers: Vec<crate::leftover_folders::LeftoverFolder>,
        /// The worktrees the manager lists but never removes, the person's and
        /// those dux cannot tell who made (empty when the worktrees could not
        /// be listed).
        others: Vec<ProjectWorktreeEntry>,
        /// Correlation id for a TUI `HandlerStatusOp` resolved in the completion
        /// handler; `None` for callers that don't drive a handler-resolved status.
        status_op_id: Option<String>,
    },
    /// A copy to the clipboard finished.
    ClipboardCopyCompleted {
        /// Human-readable success message shown in the status bar.
        label: String,
        /// Whether the copy worked, or why not.
        result: Result<(), String>,
        /// Status final resolved at the call site by the clipboard `StatusOp`, already
        /// keyed; the handler emits it for the user-facing status.
        status: crate::engine::ResolvedFinal,
    },
    /// Agents whose worktree is on a branch other than the recorded one, as
    /// session id and branch.
    BranchSyncReady(Vec<BranchSyncUpdate>),
    /// A look at dux's worktree records found agents' worktrees replaced by a folder dux
    /// cannot confirm it made, or the folder dux made back.
    WorktreeVerdicts(crate::storage::HeldVerdicts),
    /// A git branch rename for an agent finished.
    BranchRenameCompleted {
        /// The agent renamed.
        session_id: String,
        /// The branch's new name.
        new_branch: String,
        /// The title the agent had before, restored when the rename failed.
        previous_title: Option<String>,
        /// Whether git renamed the branch, or its error.
        result: Result<(), String>,
        /// Status final resolved at dispatch by the rename `StatusOp`; the handler
        /// runs its domain revert/persist and emits this for the user message.
        status: crate::engine::ResolvedFinal,
    },
    /// Rows plus whether this sample had to re-establish its CPU baseline (see
    /// [`crate::resource_stats::ResourceCollector::sample`]).
    ResourceStatsReady(Vec<ResourceStats>, bool),
    /// One run of the `gh` host probe finished; `generation` lets the handler
    /// discard a stale answer before anything else.
    GhStatusChecked {
        /// The probe run this answers.
        generation: u64,
        /// What `gh` said.
        outcome: crate::gh::GhProbe,
    },
    /// One look for the configured providers' commands finished; `generation`
    /// lets the handler discard an answer a newer look has replaced.
    ProviderCommandsChecked {
        /// The look this answers.
        generation: u64,
        /// Whether each command looked for was found, by command.
        found: std::collections::HashMap<String, bool>,
        /// Which known CLI each tracked provider's command runs, by command and
        /// `cli` setting.
        recognised: std::collections::HashMap<
            crate::engine::ProviderCliKey,
            crate::conversation::recognise::Recognition,
        >,
    },
    /// What one Codex title in tab `tab_id` showed, once Codex's files were read.
    CodexTitleRead {
        /// The tab whose terminal showed the title.
        tab_id: crate::ids::TabId,
        /// The launch that showed it.
        launch_id: u64,
        /// The title's number in its launch, so an older answer arriving late
        /// is dropped.
        seq: u64,
        /// When the title arrived, in milliseconds since the Unix epoch.
        at_ms: u64,
        /// The conversation it shows.
        outcome: crate::known_cli::codex::TitleOutcome,
        /// Whether the person approved dux's hook, when this title asked.
        approved: Option<bool>,
    },
    /// What Codex's files said about tab `tab_id` once its launch ended, or
    /// before its next start.
    CodexSettled {
        /// The tab.
        tab_id: crate::ids::TabId,
        /// The provider the tab ran.
        provider: String,
        /// The look's number: a newer look of the same tab has a higher one.
        look: u64,
        /// What dux learned.
        settled: crate::known_cli::codex::Settled,
    },
    /// Pull-request answers for the agents a sync cycle asked about.
    PrStatusReady(Vec<PrStatusResult>),
    /// The debounce that refused an agent's owed branch check has passed.
    PrCheckOwedDue(String),
    /// A one-shot PR check worker panicked; carries the session id so its
    /// `InFlightKey::PrCheck` guard is cleared without wiping the PR badge.
    PrCheckAborted(String),
    /// A refresh of one agent's pull requests that a person asked for ended.
    PullRequestsRefreshed {
        /// The agent refreshed.
        session_id: String,
        /// What the check brought back; `None` when it never asked GitHub.
        result: Option<PrStatusResult>,
        /// Why GitHub's answer is missing, when it is.
        failure: Option<PrRefreshFailure>,
    },
    /// A typed pull request reference matched against every project's configured
    /// address; `result` carries a worker failure apart from an empty match list.
    PullRequestReferenceResolved {
        /// The text the user typed, carried through so the chosen project can
        /// be handed straight to the existing lookup.
        raw_input: String,
        /// How to name the repository in a message, from
        /// [`crate::pr_reference::TypedReference::repository_label`].
        repository: String,
        /// The matches AND what could not be inspected, or why the attempt
        /// failed outright.
        result: Result<crate::pr_reference::ReferenceResolution, String>,
        /// With no match and an offer possible: the pull request as `gh`
        /// reported it, for the confirmation to show.
        offer: Option<crate::pr_reference::PullRequestCloneFacts>,
        /// With no match and an offer possible but the lookup failed: the
        /// lookup's own sentence.
        clone_unavailable: Option<String>,
        /// The op the lookup reports under, when a surface keyed one.
        status_op_id: Option<String>,
    },
    /// A `gh pr view` lookup finished.
    PullRequestResolved {
        /// The pull request, or why it could not be resolved: a status sentence, so
        /// a name in it reaches the web as a chip.
        result: Result<ResolvedPullRequest, crate::status_text::StatusText>,
        /// Correlation id for a web `HandlerStatusOp` resolved in the completion
        /// handler; `None` for the TUI, which keeps its prompt-after-resolution flow.
        status_op_id: Option<String>,
    },
    /// A `gh pr view` lookup for a manual attach finished.
    PullRequestAttachResolved {
        /// The agent the pull request is attached to.
        session_id: String,
        /// The resolved pull request, or why it could not be resolved.
        result: Result<ResolvedAttachPullRequest, crate::status_text::StatusText>,
        /// Correlation id for the keyed attach op.
        status_op_id: Option<String>,
    },
    /// Background `git worktree remove` for a session-initiated delete has
    /// finished; on error the session record must be preserved so the user can retry.
    WorktreeRemoveCompleted {
        /// The agent whose worktree was removed.
        session_id: String,
        /// What happened to each branch, or the refusal/error sentence.
        result: Result<crate::engine::RemovedBranches, crate::status_text::StatusText>,
        /// For a project-deletion cascade member that kept its folder, or any
        /// removal that kept it for another worktree inside it, the reason and
        /// whether it already instructs the user what to do next.
        kept_reason: Option<crate::engine::KeptReason>,
    },
    /// A worktree removal found operations still running in the worktree and
    /// is waiting for them. `waiting_for` names them ("a pull and a push").
    WorktreeRemoveWaiting {
        /// The agent whose worktree is being removed.
        session_id: String,
        /// What the removal is waiting for.
        waiting_for: String,
    },
    /// The look for another filesystem mounted in the worktrees of a delete
    /// ended; nothing of the agents was ended while it ran.
    WorktreeMountsChecked {
        /// The delete the look was for.
        subject: crate::engine::MountCheckSubject,
        /// Why the delete must not go ahead, when a worktree is refused.
        refusal: Option<crate::prose::Prose>,
    },
    /// A project deletion that was waiting for an agent being created in the
    /// project may go on: the create finished, or the wait ran out.
    ProjectDeletionContinue {
        /// The project being deleted.
        project_id: String,
    },
    /// Background `git switch <target_branch>` from a non-default branch warning
    /// has finished; on success the main loop continues the original action.
    NonDefaultBranchCheckoutCompleted {
        /// What runs once the switch landed.
        action: NonDefaultBranchAction,
        /// The branch switched to.
        target_branch: String,
        /// Whether the switch worked, or git's error.
        result: Result<(), String>,
        /// Correlation id for a web `HandlerStatusOp`, resolved for either action;
        /// `None` for the TUI, which keeps its unkeyed finals.
        status_op_id: Option<String>,
    },
    /// Background `create_initial_commit` for a fresh (unborn) repo has finished;
    /// on success the followup registers the project on its now-born branch.
    InitialCommitCreated {
        /// The project add the commit was made for.
        add: InitialCommitAdd,
        /// Whether the commit was made, or git's error.
        result: Result<(), crate::status_text::StatusText>,
        /// Correlation id for the web add-project op or a TUI checkout-inspect op;
        /// `None` when no keyed status is driven.
        status_op_id: Option<String>,
    },
    /// A clone's worker finished at `path` (the destination's identity, which names
    /// its in-flight key); `Err` says how it stopped short of a project.
    RepositoryCloned {
        /// The clone's op, when one was opened.
        status_op_id: Option<String>,
        /// The clone's destination.
        path: PathBuf,
        /// The name of the agent the clone is for.
        agent_name: String,
        /// The repository key a pull request clone holds, released when the
        /// pending clone is gone.
        repository_key: Option<String>,
        /// Whether the clone made a new copy or added an existing folder.
        mode: crate::clone_project::CloneMode,
        /// The clone ready to add, or how it stopped short.
        result: Result<crate::clone_project::ClonedRepository, crate::clone_project::CloneOutcome>,
    },
    /// Background inspection of the selected project checkout before opening
    /// the New Agent prompt.
    CreateAgentBranchInspected {
        /// The project inspected.
        project: Project,
        /// What its checkout is on, or why it could not be read.
        result: Result<CreateAgentBranchInspection, crate::status_text::StatusText>,
        /// Correlation id for a TUI `HandlerStatusOp` whose keyed busy is dismissed
        /// on completion; `None` for callers that don't drive one. TUI-only flow.
        status_op_id: Option<String>,
    },
    /// A project checkout's branch was read for the sidebar.
    ProjectBranchStatusReady {
        /// The project read.
        project_id: String,
        /// The checkout's branch and how it relates to the leading branch, or
        /// the error.
        result: Result<(String, ProjectBranchStatus), String>,
    },
    /// A project checkout was inspected before switching it to its default
    /// branch.
    CheckoutProjectDefaultBranchInspected {
        /// The project inspected.
        project: Project,
        /// The checkout's branch and how sure dux is it is not the default, or
        /// the error.
        result: Result<(String, Option<BranchWarningKind>), String>,
        /// Correlation id for a web checkout `HandlerStatusOp`, carried through to
        /// worker 2; `None` for the TUI.
        status_op_id: Option<String>,
    },
    /// The "Change base branch" worker finished with the project folder; the
    /// handler releases the folder, saves the base on success, and resolves the op.
    ProjectBaseBranchChanged {
        /// The project whose base branch changed.
        project: Project,
        /// The branch asked for.
        branch: String,
        /// What the switch did, or why it was refused.
        result: Result<
            crate::base_branch::BaseBranchSwitched,
            crate::base_branch::BaseBranchChangeFailure,
        >,
        /// The op the change reports under.
        status_op_id: String,
    },
    /// A config reload read the file: the new config, or why it could not be
    /// loaded.
    ConfigReloadReady(Box<Result<ReloadedConfig, String>>),
    /// A project change finished saving to the session database.
    ProjectPersistenceCompleted {
        /// The change saved.
        action: ProjectPersistenceAction,
        /// Whether it was saved, or the error.
        result: Result<(), String>,
        /// Correlation id for a TUI `HandlerStatusOp` resolved after the config write;
        /// `None` for callers that don't drive a handler-resolved status.
        status_op_id: Option<String>,
    },
    /// A scope's startup-command runs finished listing off-thread: the whole listing
    /// (newest first) plus the newest run's contents, which the picker shows.
    StartupCommandLogsLoaded {
        /// Whose startup command runs were listed.
        scope_label: crate::prose::Prose,
        /// The listing, or why it could not be read.
        result: Result<crate::startup::StartupCommandLogListing, String>,
    },
    /// One already-listed run finished reading off-thread because the user moved
    /// the selection: a reply for a run no longer selected is dropped.
    StartupCommandLogContentLoaded {
        /// The run file that was read.
        path: std::path::PathBuf,
        /// Its contents, or why it could not be read.
        result: Result<String, String>,
    },
    /// The in-process web-server flip pre-flight finished on a worker thread, where
    /// address resolution and each bind run; `warning` is a non-fatal note.
    ServerFlipPreflightReady {
        /// The bound listeners and their display URLs, or why binding failed.
        result: Result<(Vec<std::net::TcpListener>, Vec<String>), String>,
        /// A non-fatal note to show beside the result.
        warning: Option<String>,
        /// What the pre-flight learned, carried to the flip's log so it opens
        /// with the same lines `dux server` prints.
        startup: crate::serve_log::StartupNotes,
    },
    /// The background web server's bind pre-flight finished: same payload and
    /// reason as `ServerFlipPreflightReady`, but it starts a serve alongside a TUI.
    BackgroundServerPreflightReady {
        /// The bound listeners and their display URLs, or why binding failed.
        result: Result<(Vec<std::net::TcpListener>, Vec<String>), String>,
        /// A non-fatal note to show beside the result.
        warning: Option<String>,
        /// What the pre-flight learned, carried to the serve's log so it opens
        /// with the same lines `dux server` prints.
        startup: crate::serve_log::StartupNotes,
    },
    /// A live `[server] tailscale` change the background web server carried out:
    /// applying a mode can run a bounded address detection, off the caller's loop.
    TailscaleModeApplied {
        /// The mode asked for.
        mode: crate::config::TailscaleMode,
        /// What applying it did.
        outcome: crate::config::TailscaleModeOutcome,
    },
}

/// What a config reload worker read: the config, and the projects it merged and
/// saved, so the engine's apply has no SQLite, git or config file to touch again.
#[derive(Clone, Debug)]
pub struct ReloadedConfig {
    /// The reloaded config.
    pub config: Config,
    /// The runtime project list the worker built and saved back; `None` when it
    /// handed back no list, so the terminal UI keeps the list on screen and asks
    /// for another reload, and `dux server` builds the list when the reload
    /// applies.
    pub projects: Option<Vec<crate::model::Project>>,
    /// The ids of the projects in `projects` whose folder had not answered the
    /// worker yet, which the engine reads once it does.
    pub silent_projects: Vec<String>,
}

/// How a successful (non-erroring) pull worker run ended. `current_branch` is
/// the checkout's branch after the run, when the worker re-read it.
#[derive(Clone, Debug)]
pub enum PullOutcome {
    /// The branch was pulled from origin.
    Pulled {
        /// The branch the checkout is on after the pull, when it was re-read.
        current_branch: Option<String>,
        /// How that branch compares with the repository's default, read on the worker;
        /// `None` when it is the default, or was not re-read.
        default_warning: Option<BranchWarningKind>,
    },
    /// The repo has no `origin` remote: nothing to pull, and that is a normal
    /// state for local-only repos, not a failure.
    NoOrigin {
        /// The branch the checkout is on, when it was re-read.
        current_branch: Option<String>,
        /// How that branch compares with the repository's default; see
        /// [`PullOutcome::Pulled`].
        default_warning: Option<BranchWarningKind>,
    },
}

impl PullOutcome {
    pub(crate) fn current_branch(&self) -> Option<&String> {
        match self {
            PullOutcome::Pulled { current_branch, .. }
            | PullOutcome::NoOrigin { current_branch, .. } => current_branch.as_ref(),
        }
    }

    /// How the re-read branch compares with the repository's default.
    pub(crate) fn default_warning(&self) -> Option<&BranchWarningKind> {
        match self {
            PullOutcome::Pulled {
                default_warning, ..
            }
            | PullOutcome::NoOrigin {
                default_warning, ..
            } => default_warning.as_ref(),
        }
    }
}

/// What a pull runs in.
#[derive(Clone, Debug)]
pub enum PullTarget {
    /// A project's own checkout.
    Project {
        /// The project pulled.
        project_id: String,
        /// The project's display name.
        project_name: String,
        /// The branch the project leads with, when known.
        leading_branch: Option<String>,
    },
    /// An agent's worktree.
    Session,
}

/// Snapshot of session data shared with the branch-sync background worker.
#[derive(Clone, Debug)]
pub struct BranchSyncEntry {
    pub(crate) session_id: String,
    pub(crate) worktree_path: String,
    /// What git must find at the worktree before the pass reads its branch.
    pub(crate) check: crate::engine::FolderCheck,
    pub(crate) branch_name: String,
    /// When the agent was created: the HEAD reflog is read back to here.
    pub(crate) created_at: chrono::DateTime<chrono::Utc>,
    /// The birth branch of a dux-made agent whose identity is not recorded yet, read
    /// while the worktree is on it (see [`crate::branch_history::BranchIdentity`]).
    pub(crate) unidentified_birth: Option<String>,
    /// The recorded tip of each row with no identity, which a sighting must
    /// descend from to move it: nothing else says it is the same branch.
    pub(crate) recorded_tips: Vec<(String, String)>,
    /// The present record of the worktree dux made for the agent and the folder identity it
    /// holds, which the pass compares with the folder there before it reads the branch;
    /// `None` when there is nothing to compare.
    pub(crate) recorded_folder: Option<(
        crate::storage::WorktreeRecordId,
        crate::leftover_folders::FolderIdentity,
    )>,
    /// What the pass does at the worktree.
    pub(crate) watch: PassWatch,
}

/// What a branch-sync pass does at one agent's worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PassWatch {
    /// It reads the branch checked out there.
    Branch,
    /// A look found a folder other than the one `recorded_folder` names at the worktree, so
    /// the pass reads nothing there and only watches for the folder dux made to come back.
    Return,
    /// The record of the worktree could not be read, so the pass looks at nothing there and
    /// asks the engine to read the record again.
    Record,
}

/// What one branch-sync pass learned about one agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchSyncUpdate {
    pub(crate) session_id: String,
    /// The branch the worktree is on now, when it differs from the recorded one.
    pub(crate) moved_to: Option<String>,
    /// Branches the worktree's HEAD reflog shows it on since the last pass
    /// (the one it moved to among them), each with its identity.
    pub(crate) seen: Vec<crate::branch_history::SeenBranch>,
    /// The identity of an unidentified birth branch the worktree is on.
    pub(crate) birth_identity: Option<(String, crate::branch_history::BranchIdentity)>,
    /// The record of the worktree dux made for the agent and the identity the pass compared
    /// with, when the pass read another folder at its path: nothing else was read there.
    pub(crate) replaced: Option<(
        crate::storage::WorktreeRecordId,
        crate::leftover_folders::FolderIdentity,
    )>,
    /// The record of the worktree dux made for the agent and the identity the pass compared
    /// with, when the pass found that folder back at its path, a worktree of the project's
    /// repository, after a look found another there.
    pub(crate) returned: Option<(
        crate::storage::WorktreeRecordId,
        crate::leftover_folders::FolderIdentity,
    )>,
}

/// What one cycle of the pull-request sync learned about one of an agent's
/// branches: when it asked, whether GitHub lost the branch, what it returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchAskRecord {
    /// When the cycle asked.
    pub(crate) at: chrono::DateTime<chrono::Utc>,
    /// Every name the branch was asked under came back with no ref.
    pub(crate) ref_gone: bool,
    /// The pull requests the branch's discovery returned.
    pub(crate) returned: Vec<crate::model::PrKey>,
}

/// One of an agent's branches, as the pull-request sync asks about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrSyncBranch {
    /// The branch's name now.
    pub(crate) name: String,
    /// The names a rename moved it away from, which GitHub may still know it by.
    pub(crate) former_names: Vec<String>,
    /// No pull request of this branch is older than this, give or take the clock
    /// slack: when dux minted the branch, or when an earlier one was created.
    pub(crate) identity_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The commit the branch pointed at when dux last saw the agent on it.
    pub(crate) tip: Option<String>,
    /// What the last cycle that asked about it learned, `None` before any.
    pub(crate) last_ask: Option<BranchAskRecord>,
}

impl PrSyncBranch {
    /// Every name the branch may carry on GitHub: its own, then its former ones.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.former_names.iter().map(String::as_str))
    }
}

/// One answer the pull-request sync brings back for an agent.
#[derive(Clone, Debug)]
pub enum PrSyncAnswer {
    /// Discovery found it on one of the agent's branches.
    Found(crate::model::PrInfo),
    /// A refresh by number answered for a pull request the agent already has.
    Refreshed(crate::model::PrInfo),
    /// A refresh by number that GitHub answered null for: the pull request or its
    /// repository is gone or out of reach; what the agent knew stands.
    Unanswered(crate::model::PrKey),
}

/// What one sync brought back for one agent; every answer is about a named branch
/// or a numbered pull request, so it stays true whatever happened since it was asked.
#[derive(Clone, Debug)]
pub struct PrStatusResult {
    pub(crate) session_id: String,
    /// When the sync began asking GitHub. An answer about a pull request asked
    /// before one already applied for the same pull request is dropped.
    pub(crate) asked_at: std::time::Instant,
    pub(crate) answers: Vec<PrSyncAnswer>,
    /// The branches this sync asked about and what it learned of each.
    pub(crate) asked: Vec<(String, BranchAskRecord)>,
    /// The repository the agent's worktree remote names, when the sync read
    /// one: the agent's own repository.
    pub(crate) own_repo: Option<crate::git::GitHubRemote>,
}

/// Why a refresh a person asked for ended without GitHub's answer: the call
/// failed, or dux had nothing it could ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrRefreshFailure {
    /// GitHub refused the call as over its rate limit on `host`.
    RateLimited {
        /// The GitHub host asked.
        host: String,
    },
    /// `gh` brought back no usable answer from `host`: it failed, timed out or
    /// printed something unreadable.
    Unanswered {
        /// The GitHub host asked.
        host: String,
    },
    /// The check ended before it could ask, for the reason given.
    Stopped(String),
    /// A managed agent's working copy has no `origin` on a GitHub host dux may
    /// ask, so there was no repository to look in.
    NoAskableRemote,
    /// Every pull request the agent has is merged and was refreshed since, and a
    /// merged pull request is not asked again.
    AllMerged,
    /// An attached pull request lives on `host`, which dux did not ask: `gh` has
    /// no active account for it, the older `gh` serves only hosts named like
    /// github.com, or the row's repository name is malformed.
    HostNotAllowed {
        /// The host the pull request is on.
        host: String,
    },
}

/// Branch-discovery inputs for a managed agent's pull-request sync.
#[derive(Clone, Debug)]
pub(crate) struct PrSyncDiscovery {
    pub(crate) worktree_path: String,
    /// What git must find at the worktree before discovery asks it anything.
    pub(crate) check: crate::engine::FolderCheck,
    /// The branch the worktree is on now.
    pub(crate) current: PrSyncBranch,
    /// Every other branch the worktree has been on, except the project's
    /// leading branch.
    pub(crate) history: Vec<PrSyncBranch>,
    /// `[ui] pr_history_branches_per_cycle`, already clamped.
    pub(crate) history_per_cycle: usize,
}

/// Snapshot of one agent shared with the pull-request sync worker.
#[derive(Clone, Debug)]
pub struct PrSyncEntry {
    pub(crate) session_id: String,
    /// `Some` for an agent in a project worktree git may run in (which discovers
    /// pull requests by branch), `None` otherwise (which only refreshes the ones
    /// it has).
    pub(crate) discovery: Option<PrSyncDiscovery>,
    /// Every pull request the agent has, found or attached, hidden included.
    pub(crate) known: Vec<crate::model::AgentPr>,
    /// Whether the agent process has exited: its closed pull requests, and a
    /// fully-merged current branch, are left to the deliberate triggers.
    pub(crate) agent_exited: bool,
    /// Whether the agent sits in the list's INACTIVE tail, as `flat_list::is_inactive`
    /// decides; the blind poll puts these entries on the inactive clock.
    pub inactive: bool,
    /// `[ui] pr_settled_recheck_seconds`, already clamped.
    pub(crate) settled_recheck: chrono::TimeDelta,
}

/// A project change to save to the session database.
#[derive(Clone, Debug)]
pub enum ProjectPersistenceAction {
    /// Register a project.
    Add {
        /// The project registered.
        project: Box<Project>,
        /// The line reported once it is saved.
        status_message: crate::status_text::StatusText,
    },
    /// Forget a project, keeping its worktrees.
    Remove {
        /// The project forgotten.
        project_id: String,
        /// Its display name.
        project_name: String,
    },
    /// Delete a project and its worktrees.
    Delete {
        /// The project deleted.
        project_id: String,
        /// Its display name.
        project_name: String,
    },
    /// Change a project's default provider.
    UpdateDefaultProvider {
        /// The project changed.
        project_id: String,
        /// Its display name.
        project_name: String,
        /// The provider it now defaults to, or `None` to follow the global
        /// default.
        provider: Option<ProviderKind>,
        /// The global default, named when the project follows it.
        global_default: ProviderKind,
    },
    /// Change whether a project's agents reopen at startup.
    UpdateAutoReopen {
        /// The project changed.
        project_id: String,
        /// Its display name.
        project_name: String,
        /// The project's choice, or `None` to follow the global setting.
        auto_reopen_agents: Option<bool>,
    },
    /// Change a project's startup command.
    UpdateStartupCommand {
        /// The project changed.
        project_id: String,
        /// Its display name.
        project_name: String,
        /// The command new agents run, or `None` for none.
        startup_command: Option<String>,
    },
    /// Set or remove some of a project's environment variables, leaving the
    /// others as the save finds them.
    ChangeEnv {
        /// The project changed.
        project_id: String,
        /// Its display name.
        project_name: String,
        /// Each variable changed, by name: its new value, or `None` to remove it.
        changes: BTreeMap<String, Option<String>>,
    },
}

/// What turns `opened` into `edited`: each variable added or changed, with its
/// value, and each removed, with `None`. A variable the two agree on is not
/// named, so a save of these leaves it as the save finds it.
pub fn env_changes(
    opened: &BTreeMap<String, String>,
    edited: &BTreeMap<String, String>,
) -> BTreeMap<String, Option<String>> {
    let removed = opened
        .keys()
        .filter(|name| !edited.contains_key(*name))
        .map(|name| (name.clone(), None));
    let set = edited
        .iter()
        .filter(|(name, value)| opened.get(*name) != Some(*value))
        .map(|(name, value)| (name.clone(), Some(value.clone())));
    removed.chain(set).collect()
}

#[cfg(test)]
impl WorkerEvent {
    /// A branch-sync pass that saw each `(session, branch)` switch and nothing
    /// else.
    pub(crate) fn branch_sync_moved(moves: Vec<(String, String)>) -> Self {
        Self::BranchSyncReady(
            moves
                .into_iter()
                .map(|(session_id, branch)| BranchSyncUpdate {
                    session_id,
                    moved_to: Some(branch),
                    seen: Vec::new(),
                    birth_identity: None,
                    replaced: None,
                    returned: None,
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod review_copy_consent_tests {
    use super::{ReviewCopyAnswer, ReviewCopyConsent, ShownReason};

    #[test]
    fn a_request_reads_as_the_consent_it_gave() {
        let read = |agreed, warned: Option<&str>, by_flag| {
            ReviewCopyConsent::from_request(
                ReviewCopyAnswer { agreed, by_flag },
                warned.map(str::to_string),
            )
        };
        assert_eq!(
            read(false, Some("w"), true),
            ReviewCopyConsent::WithheldByFlag
        );
        assert_eq!(read(false, None, false), ReviewCopyConsent::Withheld);
        assert_eq!(read(true, None, true), ReviewCopyConsent::Blanket);
        assert_eq!(
            read(true, Some("w"), false),
            ReviewCopyConsent::Warned("w".to_string())
        );
    }

    #[test]
    fn an_upfront_agreement_names_its_reason_or_reads_as_a_request() {
        let read = |agreed, reason: Option<&str>, by_flag| {
            ReviewCopyConsent::from_upfront(
                ReviewCopyAnswer { agreed, by_flag },
                reason.map(str::to_string),
                Some("b".to_string()),
            )
        };
        assert_eq!(
            read(true, Some("busy"), false),
            ReviewCopyConsent::Reason(Box::new(ShownReason {
                kind: "busy".to_string(),
                branch: Some("b".to_string()),
            }))
        );
        assert_eq!(read(true, None, false), ReviewCopyConsent::Blanket);
        assert_eq!(
            read(false, Some("busy"), true),
            ReviewCopyConsent::WithheldByFlag
        );
    }
}

#[cfg(test)]
mod branches_a_failure_deletes_tests {
    use super::CreateAgentRequest;
    use crate::engine::test_support::{sample_project, sample_session};

    /// A create of an agent in project `p1` on a new branch.
    fn new_branch(custom_name: Option<&str>) -> CreateAgentRequest {
        CreateAgentRequest::NewProject {
            project: sample_project("p1", "/repo"),
            custom_name: custom_name.map(str::to_string),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        }
    }

    /// A create of an agent in project `p1` on its existing branch `name`.
    fn existing_branch(name: &str) -> CreateAgentRequest {
        CreateAgentRequest::NewProject {
            project: sample_project("p1", "/repo"),
            custom_name: Some(name.to_string()),
            use_existing_branch: true,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        }
    }

    /// A fork of an agent of project `p1`.
    fn fork(custom_name: Option<&str>) -> CreateAgentRequest {
        CreateAgentRequest::ForkSession {
            project: sample_project("p1", "/repo"),
            source_session: Box::new(sample_session("s1", "p1", "source")),
            source_label: "source".to_string(),
            custom_name: custom_name.map(str::to_string),
        }
    }

    /// A create from a pull request of project `p1`.
    fn pull_request(custom_name: Option<&str>) -> CreateAgentRequest {
        CreateAgentRequest::PullRequest {
            project: sample_project("p1", "/repo"),
            host: "github.com".to_string(),
            owner_repo: "owner/repo".to_string(),
            number: 7,
            title: "A change".to_string(),
            state: "OPEN".to_string(),
            head_branch: "their-branch".to_string(),
            custom_name: custom_name.map(str::to_string),
            use_existing_branch: false,
            review_copy: super::ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        }
    }

    /// Each kind of create says which branches its failure deletes: the one a
    /// typed name makes, none when it makes no branch, and that it does not
    /// know yet when dux picks the branch's name along the way, as for a
    /// generated name or a pull request's branch.
    #[test]
    fn each_kind_of_create_names_the_branches_its_failure_deletes() {
        let project = sample_project("p1", "/repo");
        let cases: Vec<(&str, CreateAgentRequest, Option<Vec<String>>)> = vec![
            (
                "a typed new branch",
                new_branch(Some("typed")),
                Some(vec!["typed".to_string()]),
            ),
            ("a generated name", new_branch(None), None),
            (
                "an existing branch",
                existing_branch("there"),
                Some(Vec::new()),
            ),
            ("a pull request", pull_request(None), None),
            (
                "a pull request under a typed name",
                pull_request(Some("typed")),
                None,
            ),
            (
                "a fork under a typed name",
                fork(Some("forked")),
                Some(vec!["forked".to_string()]),
            ),
            (
                "a fork with no name, which is refused",
                fork(None),
                Some(Vec::new()),
            ),
            (
                "a worktree dux made",
                CreateAgentRequest::ExistingManagedWorktree {
                    project: project.clone(),
                    worktree_path: "/wt/free".into(),
                    branch_name: "free".to_string(),
                    custom_name: None,
                },
                Some(Vec::new()),
            ),
            (
                "a worktree the person made",
                CreateAgentRequest::ExternalWorktree {
                    project: project.clone(),
                    worktree_path: "/wt/mine".into(),
                    branch_name: "mine".to_string(),
                    custom_name: None,
                    agents: Vec::new(),
                    projects: Vec::new(),
                },
                Some(Vec::new()),
            ),
            (
                "a folder the person chose",
                CreateAgentRequest::Standalone {
                    folder: "/somewhere".into(),
                    title: "here".to_string(),
                    provider: crate::model::ProviderKind::new("claude"),
                    working_copies: Vec::new(),
                },
                Some(Vec::new()),
            ),
            (
                "a folder dux makes",
                CreateAgentRequest::StandaloneInNewFolder {
                    root: "/somewhere".into(),
                    title: "here".to_string(),
                    provider: crate::model::ProviderKind::new("claude"),
                },
                Some(Vec::new()),
            ),
        ];

        for (what, request, going) in cases {
            assert_eq!(request.branches_a_failure_deletes(), going, "{what}");
        }
    }
}
