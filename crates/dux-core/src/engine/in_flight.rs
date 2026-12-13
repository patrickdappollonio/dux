use crate::ids::TabId;
use std::collections::HashSet;

/// Typed key into the `Engine::in_flight` set, for every command or worker that
/// needs single-instance semantics; rate limits and arm switches use their own.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum InFlightKey {
    /// An agent create is running; only one runs at a time.
    CreateAgent,
    /// A provider launch is in flight for this tab, keyed by tab id because a
    /// launching sibling owns a provider's conversation per tab, not per session.
    AgentLaunch(TabId),
    /// An intentional git branch rename is in flight for this session id. While
    /// set, the branch-sync poller must not read this rename as external drift.
    BranchRename(String),
    /// A pull is running in this repository path.
    Pull(String),
    /// A standalone agent's folder is being classified, one probe at a time per
    /// agent; cleared by the `FolderRepoStatusReady` handler.
    FolderRepoProbe(String),
    /// A working copy is being checked out again for this agent, one at a time;
    /// cleared by `WorkingCopyRecreated` whether the recreate succeeded or failed.
    RecreateWorkingCopy(String),
    /// A resource monitor sample is running.
    ResourceStats,
    /// A look for the providers' commands is running, one at a time: a look
    /// that hangs is never joined by another; cleared when its answer lands.
    ProviderCommandCheck,
    /// A one-shot PR check is running for this session id, bounding concurrent
    /// `gh` subprocesses; cleared by the `PrStatusReady`/`PrCheckAborted` handlers.
    PrCheck(String),
    /// A manual pull-request attach is resolving for this session id, so its other
    /// pull-request operations are refused. Every dispatch ends in one resolution.
    PrAttach(String),
    /// Creating an initial commit for the repo at this path, then registering it,
    /// keyed by canonical path so two requests cannot both append a commit.
    InitialCommit(String),
    /// A repository is being cloned into this destination for a new project;
    /// nothing else writes a repository into a folder there while it is set.
    Clone(std::path::PathBuf),
    /// A repository is being cloned for a new agent from a pull request, as
    /// `host/owner/repo` lowercased without `.git`, held until the project exists.
    CloneRepository(String),
    /// An operation that switches the branch of the project folder at `path` is
    /// running, one per folder whichever surface asked; `action` names it for refusals.
    ProjectFolder {
        /// The project folder.
        path: String,
        /// Which of the three folder operations holds it.
        action: ProjectFolderAction,
    },
    /// The admission keys, one per thing a client can change, held by an
    /// operation record from admission until it finishes ([`crate::operations`]).
    Agent(String),
    /// One agent tab.
    Tab(TabId),
    /// One terminal.
    Terminal(String),
    /// One project.
    Project(String),
    /// The `[macros]` list, as one thing.
    MacroList,
    /// The global `[env]` table, as one thing.
    GlobalEnv,
    /// The `[providers.*]` tables and `[defaults] provider`, as one thing.
    ProviderList,
    /// One project's `[[projects]]` entry in `config.toml`, by project id.
    ProjectEntry(String),
    /// One other setting in `config.toml`, by its dotted path.
    ConfigSetting(String),
}

impl InFlightKey {
    /// The folder this operation writes a repository into, for the keys that
    /// do: at most one of them may hold a folder at a time.
    pub(crate) fn folder_written(&self) -> Option<&std::path::Path> {
        match self {
            Self::Clone(path) => Some(path),
            Self::InitialCommit(path) => Some(std::path::Path::new(path)),
            _ => None,
        }
    }
}

/// The operations that switch a project folder's branch and therefore share
/// its [`InFlightKey::ProjectFolder`] lock.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ProjectFolderAction {
    /// "Check out default branch".
    CheckoutDefaultBranch,
    /// "Change base branch".
    ChangeBaseBranch,
    /// "Pull project", which switches the folder to its base before pulling.
    Pull,
}

impl ProjectFolderAction {
    /// What dux is doing, as the refusal sentence names it:
    /// "dux is already {this} for project ...".
    pub(crate) fn running_phrase(self) -> &'static str {
        match self {
            Self::CheckoutDefaultBranch => "checking out the default branch",
            Self::ChangeBaseBranch => "changing the base branch",
            Self::Pull => "pulling",
        }
    }
}

/// Convenience alias so call sites can spell the storage shape once.
pub type InFlightSet = HashSet<InFlightKey>;

/// The expected branch names for an in-flight intentional rename, so
/// `BranchSyncReady` skips the user's own rename and logs unrelated drift.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenameExpectation {
    /// The branch the worktree was on before the rename dispatched; a
    /// `BranchSyncReady` still reporting it means the rename has not landed.
    pub(crate) old_branch: String,
    /// The branch `git branch -m` is moving to. A `BranchSyncReady` reporting
    /// it is the rename completing, which is expected, so skip quietly.
    pub(crate) new_branch: String,
}

impl RenameExpectation {
    /// True when `branch` is one of the two values expected while this rename
    /// is in flight (the still-pending old name or the target new name).
    pub fn matches(&self, branch: &str) -> bool {
        branch == self.old_branch || branch == self.new_branch
    }
}

/// Why `Engine::prepare_branch_rename` refused to start a rename; the engine
/// mutated nothing, and each surface maps these to its own error string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BranchRenameRejection {
    /// The requested name was empty (after trimming) while the branch was to
    /// be renamed too. An empty name alone is a reset, not a refusal.
    EmptyName,
    /// The requested name failed `git::is_valid_agent_name`.
    MalformedName,
    /// A branch rename is already in flight for this session.
    AlreadyInFlight,
    /// The agent's worktree is being removed, so nothing new may start in it.
    WorktreeBeingRemoved,
}

/// The parameters the git branch-rename worker runs with, and the session and
/// previous title a failed spawn rolls back through `Engine::revert_optimistic_rename`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchRenameDispatch {
    /// The session whose branch is being renamed.
    pub session_id: String,
    /// The worktree the `git branch -m` runs in.
    pub worktree_path: String,
    /// The branch name before the rename (the `git branch -m` source).
    pub(crate) old_branch: String,
    /// The branch name to move to (the `git branch -m` target).
    pub(crate) new_branch: String,
    /// The title the session carried before the optimistic write, so the
    /// surface (or the completion/unwind handlers) can restore it on failure.
    pub(crate) previous_title: Option<String>,
}

/// The decision and side effects computed by `Engine::prepare_branch_rename`;
/// every surface reads this value so the decision cannot drift between them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BranchRenamePlan {
    /// The rename was refused before any state change; surface the matching
    /// error and stop.
    Rejected(BranchRenameRejection),
    /// The display title was updated and no git branch rename is required: title-only,
    /// or the new name already matches the branch. `sync_branches` is true only for title-only.
    TitleWritten {
        /// The name written.
        name: String,
        /// Whether branch-sync state is refreshed too.
        sync_branches: bool,
    },
    /// The name was empty, so the custom title was removed and the label is
    /// back to the branch name (for a standalone agent, the folder's name).
    TitleCleared,
    /// The name asked for is the one the agent already has and no branch is
    /// renamed, so nothing was written; the surface says nothing changed.
    Unchanged,
    /// The display title was updated and the expectation stashed; the surface
    /// must dispatch the git rename worker with these parameters.
    RenameBranch(BranchRenameDispatch),
    /// The target session vanished before the rename could be prepared, so the
    /// optimistic title write found nothing either. The surface stays silent.
    Noop,
    /// The new title could not be saved, so the old one was put back and
    /// nothing was renamed; carries the storage error to report.
    NotSaved(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_expectation_matches_only_old_and_new() {
        // The pure expected-vs-unexpected decision the branch-sync guard keys on:
        // the still-pending old name and the target new name are expected; any
        // other observed branch is unexpected (and gets logged/deferred).
        let exp = RenameExpectation {
            old_branch: "old-branch".to_string(),
            new_branch: "new-branch".to_string(),
        };
        assert!(
            exp.matches("old-branch"),
            "still-pending old name is expected"
        );
        assert!(exp.matches("new-branch"), "target new name is expected");
        assert!(
            !exp.matches("surprise-branch"),
            "an unrelated branch is unexpected"
        );
        assert!(!exp.matches(""), "empty is unexpected");
    }
}
