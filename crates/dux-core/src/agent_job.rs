//! Standalone background-job functions that spawn a CLI provider PTY for a
//! new or relaunching agent; results go back to the App's worker threads via `worker_tx`.

use crate::agent_environment::AgentEnvironment;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use chrono::Utc;
use uuid::Uuid;

use crate::config::{Config, DuxPaths, check_provider_available};
use crate::model::{
    AgentSession, AgentWorkspace, BranchProvenance, FolderWorkspace, ManagedWorkspace,
    SessionStatus,
};
use crate::program_status::launch_listens;
use crate::prose::Prose;
use crate::startup::{StartupCommandRun, run_startup_command};
use crate::worker::{
    AgentLaunchFailedData, AgentLaunchKind, AgentLaunchReadyData, AgentLaunchRequest,
    CreateAgentRequest, WorkerEvent,
};
use crate::{gh, git, logger};

/// What to do when the copy's HEAD-equality guard fails: the source checkout and
/// the new worktree are on different commits, so the delta has a different base.
enum HeadMismatch {
    /// Skip the copy and append a visible note to the create status (fresh
    /// agents: the project checkout simply is not on that branch's commit).
    SkipWithNote { branch: String },
    /// Fail the creation (forks: equal HEADs hold by construction, so a
    /// mismatch means the source moved mid-create).
    Fail,
}

/// Roll back a create that failed after its worktree existed: the worktree goes
/// when dux made the folder, and the branch only when dux also minted it, for the agent
/// created at `created_at`, as git shows when the folder is gone.
fn rollback_created_worktree(
    repo_path: &Path,
    managed: &ManagedWorkspace,
    session_id: &str,
    created_at: chrono::DateTime<Utc>,
    rollback: Option<&Rollback>,
) {
    let worktree = Path::new(&managed.worktree_path);
    let Some(rollback) = rollback else {
        // Nothing to run the removal pipeline with: the worktree is left for
        // the user rather than removed without ending what runs in it.
        logger::warn(&format!(
            "a failed agent create kept its worktree at {}: nothing could end what runs in it \
             first",
            worktree.display()
        ));
        return;
    };
    let registry = &rollback.registries.processes;
    let ops = &rollback.registries.worktrees;
    // Everything the create started, and every other session started in the folder,
    // ends first, exactly as an agent delete's removal ends them.
    let mut sessions = registry.sessions_of(session_id);
    sessions.extend(registry.sessions_in(worktree));
    sessions.sort_by_key(|session| (session.sid, session.started_at));
    sessions.dedup();
    // The branch is put back where the user had it, inside the worktree that holds it
    // and before the removal, so no other worktree checks it out between move and undo.
    let mut rewind_failed = !sessions.is_empty() && rollback.moved_forward.is_some();
    if !sessions.is_empty() {
        // Left to the guarded fallback after the removal.
    } else if let Some(moved) = &rollback.moved_forward
        && let Err(err) = git::rewind_worktree(worktree, &moved.commit, &moved.old_tip)
    {
        logger::warn(&crate::format_whole!(
            "could not put \"{}\" back from inside its worktree: {err:#}",
            moved.branch
        ));
        rewind_failed = true;
    }
    let snapshot = std::sync::OnceLock::new();
    let _ = snapshot.set(crate::process_sessions::snapshot(&sessions));
    let processes = crate::engine::RemovalProcesses {
        sessions: sessions.clone(),
        snapshot: std::sync::Arc::new(snapshot),
        grace: rollback.grace,
    };
    // The same claim every removal takes, then the create's own hold on the folder
    // is let go: the removal waits for every hold, and this one is the create's.
    let claim = ops.announce_removal(worktree);
    ops.release_owner(&crate::worktree_ops::HoldOwner::CreateOp(
        rollback.create_key.clone(),
    ));
    // No answer from a dialog: the provenance decides, so only a branch this
    // create minted goes with the worktree. The agent's creation time is what lets
    // git show the branch is the one minted when the folder is already gone.
    let result = crate::engine::perform_deferred_removal_in(
        session_id,
        &repo_path.to_string_lossy(),
        managed,
        &crate::branch_history::BranchPlan::legacy(managed, Some(created_at), None),
        &processes,
        crate::engine::RemovalCoordinationInputs {
            claim,
            wait: rollback.wait,
            waiting_tx: None,
            registry: registry.clone(),
            live: registry.clone(),
            db_path: rollback.db_path.clone(),
        },
        crate::engine::RemovalPlace::Worktree,
    );
    let folder_gone = match &result {
        Err(crate::engine::KeptReason::FolderGone { registration, .. }) => Some(*registration),
        Ok(_) | Err(_) => None,
    };
    settle_rolled_back_worktree(&rollback.db_path, rollback.record, worktree, folder_gone);
    match result {
        // Ended, and the folder is gone: nothing of the create's is left to
        // follow.
        Ok(_) => {
            registry.unregister(&sessions);
            // The rewind inside the worktree did not happen, so the branch is
            // put back from outside, guarded by the value the move set.
            if rewind_failed
                && let Some(moved) = &rollback.moved_forward
                && let Err(err) = git::fast_forward_branch(
                    repo_path,
                    &moved.branch,
                    &moved.commit,
                    &moved.old_tip,
                )
            {
                logger::error(&crate::format_whole!(
                    "could not put \"{}\" back after the failed create: {err:#}",
                    moved.branch
                ));
            }
        }
        Err(reason) => {
            let told = match reason {
                // Whole sentences already: nothing of the folder was there to keep.
                crate::engine::KeptReason::FolderGone { prose, .. } => crate::status_text![
                    "The agent was not created. ",
                    crate::status_text::StatusText::from(prose)
                ],
                reason => crate::status_text![
                    "The agent was not created, and its new worktree was kept: ",
                    crate::status_text::StatusText::from(reason.into_prose())
                ],
            };
            logger::warn(&format!(
                "a failed agent create could not remove its worktree at {}: {told}",
                worktree.display()
            ));
            let _ = rollback.worker_tx.send(WorkerEvent::PollerStatus(
                crate::engine::StatusUpdate::warning(told),
            ));
        }
    }
}

/// Settles the record claimed at `claimed` once git answered: made where git made it, with
/// the identity of its folder and of the repository's git common directory, else never made,
/// with a record of its own for a worktree git lists there in the repository at `repo`, since
/// git can fail after making it. A failure is logged.
fn settle_claimed_worktree(
    db_path: &Path,
    id: crate::storage::WorktreeRecordId,
    claimed: &Path,
    made: Option<&Path>,
    repo: &Path,
) {
    let settled = crate::storage::SessionStore::open_live(db_path).and_then(|store| match made {
        Some(path) => store.worktree_record_made(
            id,
            &path.to_string_lossy(),
            crate::leftover_folders::folder_identity(path)
                .ok()
                .flatten(),
            git::work_tree_identity(path).and_then(|(_, common)| {
                crate::leftover_folders::folder_identity(&common)
                    .ok()
                    .flatten()
            }),
        ),
        None => match look_at_claim(repo, claimed) {
            Some(look) => store.settle_claimed_worktree(id, &look),
            // Left creating: the next start asks git again.
            None => Ok(()),
        },
    });
    if let Err(err) = settled {
        logger::warn(&format!(
            "could not record how the worktree at {} was made: {err:#}",
            claimed.display()
        ));
    }
}

/// Whether git registers a worktree at `worktree` in `repo`, when nothing is at that path;
/// `None` while something is there or the path cannot be read. Blocking: it runs git.
fn registration_of_a_gone_folder(
    repo: &Path,
    worktree: &Path,
) -> Option<crate::storage::Registration> {
    if git::directory_presence(worktree) != git::DirectoryPresence::Missing {
        return None;
    }
    Some(match git::worktree_registration_checked(repo, worktree) {
        Ok(true) => crate::storage::Registration::Registered,
        Ok(false) => crate::storage::Registration::Unregistered,
        Err(_) => crate::storage::Registration::Unknown,
    })
}

/// Records whether the worktree a failed create made, claimed as `record`, is gone after
/// taking it back, by looking at its folder, or, when the take-back found nothing there and
/// removed nothing, by whether git registers it, as `folder_gone` says. A failure is logged.
fn settle_rolled_back_worktree(
    db_path: &Path,
    record: Option<crate::storage::WorktreeRecordId>,
    worktree: &Path,
    folder_gone: Option<crate::storage::Registration>,
) {
    let Some(record) = record else {
        return;
    };
    let Some(look) = look_at_folder(worktree) else {
        return;
    };
    let settled = crate::storage::SessionStore::open_live(db_path)
        .and_then(|store| store.worktree_record_rolled_back(record, look, folder_gone));
    if let Err(err) = settled {
        logger::warn(&format!(
            "could not record what became of the worktree at {}: {err:#}",
            worktree.display()
        ));
    }
}

/// Whether a folder is at `path`, by dux's own look begun at or after `since`, or `None` when
/// the folder does not answer within [`crate::folder_wait::SILENT_AFTER`] or answers with an
/// error. Blocking.
fn look_after(path: &Path, since: std::time::Instant) -> Option<crate::storage::WorktreeLook> {
    // A look already under way when this asks began before it; the second is begun after.
    for _ in 0..2 {
        let (place, started) = crate::folder_wait::place_now_and_when(path)?;
        if started < since {
            continue;
        }
        if place.is_unheard() {
            return None;
        }
        return Some(if place.is_gone() {
            crate::storage::WorktreeLook::Missing
        } else {
            crate::storage::WorktreeLook::There
        });
    }
    None
}

/// Whether a folder is at `path`, or `None` when the look failed. Blocking.
pub(crate) fn look_at_folder(path: &Path) -> Option<crate::storage::WorktreeLook> {
    match git::directory_presence(path) {
        git::DirectoryPresence::Present => Some(crate::storage::WorktreeLook::There),
        git::DirectoryPresence::Missing => Some(crate::storage::WorktreeLook::Missing),
        git::DirectoryPresence::Indeterminate => None,
    }
}

/// What git lists in the repository at `repo` at the path a create claimed, or `None` when
/// git could not answer. Blocking.
pub(crate) fn look_at_claim(repo: &Path, claimed: &Path) -> Option<crate::storage::ClaimLook> {
    let listed = git::listed_worktree_at(repo, claimed).ok()?;
    Some(match listed {
        Some(worktree) if !worktree.prunable => crate::storage::ClaimLook::Listed {
            path: worktree.path.to_string_lossy().into_owned(),
            branch: worktree.branch_name,
        },
        Some(_) | None => crate::storage::ClaimLook::NotListed,
    })
}

/// Settles, on a thread of its own, the record `mark` names of the worktree a removal that
/// ran left at `worktree`, so nothing the person waits for waits on it; see
/// [`settle_removal_record`].
pub(crate) fn settle_removal_record_later(
    db_path: PathBuf,
    worktree: PathBuf,
    mark: Option<crate::storage::RemovalMark>,
) {
    let Some(mark) = mark else {
        return;
    };
    let ran = std::time::Instant::now();
    if let Err(err) = std::thread::Builder::new()
        .name("dux-removal-record".to_string())
        .spawn(move || settle_removal_record(&db_path, &worktree, mark, ran))
    {
        logger::warn(&format!(
            "could not start recording what a worktree removal left: {err}"
        ));
    }
}

/// Settles the record `mark` names by a look at `worktree` begun after `ran`, when the removal
/// ended, a folder there by its identity; a folder that does not answer, or whose identity
/// cannot be read, leaves it being removed, for the next start. Blocking.
pub(crate) fn settle_removal_record(
    db_path: &Path,
    worktree: &Path,
    mark: crate::storage::RemovalMark,
    ran: std::time::Instant,
) {
    let look = match look_after(worktree, ran) {
        Some(crate::storage::WorktreeLook::Missing) => crate::storage::WorktreeLook::Missing,
        Some(
            crate::storage::WorktreeLook::There
            | crate::storage::WorktreeLook::Folder(_)
            | crate::storage::WorktreeLook::NotAFolder,
        ) => match crate::leftover_folders::worktree_look(worktree) {
            Some(
                look @ (crate::storage::WorktreeLook::Folder(_)
                | crate::storage::WorktreeLook::NotAFolder),
            ) => look,
            Some(crate::storage::WorktreeLook::There | crate::storage::WorktreeLook::Missing)
            | None => return,
        },
        None => return,
    };
    let settled = crate::storage::SessionStore::open_live(db_path)
        .and_then(|store| store.settle_removed_worktree(mark, look));
    if let Err(err) = settled {
        logger::warn(&format!(
            "could not record what became of the worktree at {}: {err:#}",
            worktree.display()
        ));
    }
}

/// What a failed create needs to take its worktree back through the one
/// removal pipeline every other removal goes through.
#[derive(Clone)]
struct Rollback {
    /// A branch the create moved forward, put back once its worktree is gone.
    moved_forward: Option<MovedForward>,
    registries: CreateJobRegistries,
    create_key: String,
    grace: std::time::Duration,
    wait: std::time::Duration,
    worker_tx: Sender<WorkerEvent>,
    db_path: PathBuf,
    /// The record the create claimed for its worktree, which the rollback settles.
    record: Option<crate::storage::WorktreeRecordId>,
}

/// A copy of uncommitted changes planned by a per-request arm and executed in the
/// common tail, after the provider availability check.
struct PendingCopy {
    /// The project checkout, or the fork's source worktree.
    source: PathBuf,
    /// Short human description of the source for progress/error messages.
    source_desc: crate::status_text::StatusText,
    on_head_mismatch: HeadMismatch,
    /// What git must find at a source agent's folder before the copy reads
    /// it; `None` for the project checkout, which its own rule guards.
    check: Option<crate::engine::FolderCheck>,
}

struct ManagedCreatePlan {
    project: crate::model::Project,
    resolved_provider: crate::config::ResolvedProvider,
    source_branch: String,
    status_message: crate::status_text::StatusText,
    /// Which surfaces withhold `status_message`: the web only for a create whose
    /// answer the new row and pane already show, none otherwise.
    status_quiet: crate::statusline::QuietSurfaces,
    branch_name: String,
    worktree_path: PathBuf,
    owns_worktree: bool,
    title: Option<String>,
    launch_with_resume: bool,
    pending_copy: Option<PendingCopy>,
    /// A warning sentence that leads the final and makes it a warning, for
    /// something the user must act on, such as a fresh copy lacking commits.
    status_lead: Option<crate::status_text::StatusText>,
    /// The pull request to pin the agent to once it is committed; see
    /// [`crate::worker::PullRequestPin`].
    pull_request_pin: Option<Box<crate::worker::PullRequestPin>>,
    /// Which worktree the agent works in.
    worktree: PlannedWorktree,
    /// The branch this create moved forward, put back if the create fails
    /// after the move.
    moved_forward: Option<MovedForward>,
}

/// Which worktree a planned create's agent works in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlannedWorktree {
    /// One of dux's, on a branch whose provenance this records.
    Managed(BranchProvenance),
    /// One the person made, run in as it is.
    External,
}

impl PlannedWorktree {
    /// The new agent's workspace in `project`, at `worktree_path` on
    /// `branch_name`, started from `source_branch`.
    fn workspace(
        self,
        project: &crate::model::Project,
        source_branch: String,
        branch_name: String,
        worktree_path: &Path,
    ) -> AgentWorkspace {
        let worktree_path = worktree_path.to_string_lossy().to_string();
        match self {
            Self::Managed(branch_provenance) => AgentWorkspace::Managed(ManagedWorkspace {
                project_id: project.id.clone(),
                project_path: Some(project.path.clone()),
                source_branch,
                initial_branch: branch_name.clone(),
                branch_provenance,
                branch_name,
                worktree_path,
            }),
            Self::External => AgentWorkspace::External(crate::model::ExternalWorkspace {
                project_id: project.id.clone(),
                project_path: Some(project.path.clone()),
                source_branch,
                initial_branch: branch_name.clone(),
                branch_name,
                worktree_path,
            }),
        }
    }
}

/// A branch moved from `old_tip` to `commit` for a create.
#[derive(Clone)]
struct MovedForward {
    branch: String,
    old_tip: String,
    commit: String,
}

/// Who withholds a create's final when the new row and its pane already show it:
/// the web only; the terminal UI's row can sit outside the visible scroll area.
const ROW_AND_PANE_CREATE_QUIET: crate::statusline::QuietSurfaces =
    crate::statusline::QuietSurfaces::WEB;

/// How many review names a fresh copy of a pull request tries before giving up:
/// `<branch>-review`, then `<branch>-review-2` up to this number, which bounds the git calls.
const REVIEW_NAME_LIMIT: u32 = 20;

/// The `n`th review name for `busy`: `<busy>-review`, `<busy>-review-2`, ...
fn review_name(busy: &str, n: u32) -> String {
    if n == 1 {
        format!("{busy}-review")
    } else {
        format!("{busy}-review-{n}")
    }
}

/// Whether `branch` is the pull request's own branch or one of the review
/// copies [`review_name`] makes of it.
fn is_copy_of(branch: &str, head_branch: &str) -> bool {
    let Some(rest) = branch.strip_prefix(head_branch) else {
        return false;
    };
    rest.is_empty()
        || rest == "-review"
        || rest
            .strip_prefix("-review-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A pull request whose own branch cannot be used as it is, so the new agent
/// gets a fresh copy of the pull request on a branch of its own instead.
struct FreshCopy {
    /// The pull request's branch, which was left as it is.
    busy_branch: String,
    reason: FreshCopyReason,
    /// The review branch the copy is made on.
    new_branch: String,
}

/// Why the pull request's own branch was left alone.
enum FreshCopyReason {
    /// Another worktree has it checked out.
    Busy(git::BranchHolder),
    /// It is a local branch that does not contain the pull request's head
    /// commit, so it is not the pull request's code.
    Diverged,
    /// Git could not say whether it contains the head commit (carries git's
    /// reason), so it is left alone as well.
    Unknown(String),
    /// Git could not say whether another worktree has it checked out (carries git's
    /// reason); a branch that may be checked out is never moved or reused.
    HolderUnknown(String),
    /// The user typed a name in the form of a review copy of the pull request's
    /// branch, which makes the agent a review copy all the same.
    Typed,
}

impl FreshCopyReason {
    /// The word that opens the identifier of a warning about this reason, and
    /// that an agreement given before the copy's name was known is matched on.
    fn kind(&self) -> &'static str {
        match self {
            Self::Busy(_) => BUSY_KIND,
            Self::Typed => "typed",
            Self::Diverged => "diverged",
            Self::Unknown(_) => "unknown",
            Self::HolderUnknown(_) => "holder-unknown",
        }
    }
}

/// [`FreshCopyReason::kind`] of a branch another worktree has checked out.
const BUSY_KIND: &str = "busy";

impl FreshCopy {
    /// What the user agrees to by agreeing to this copy: the pull request, why the
    /// branch was left alone with the warning's detail, and the copy's name.
    fn warned(&self, number: u64) -> String {
        let detail = match &self.reason {
            FreshCopyReason::Busy(holder) => {
                // What the warning says about the holder: where, and whether
                // that is the project folder or a folder that is gone.
                let state = if std::fs::symlink_metadata(&holder.worktree.path).is_err() {
                    "gone"
                } else if holder.is_project_folder {
                    "project"
                } else {
                    "live"
                };
                format!("{}|{state}", holder.worktree.path.display())
            }
            FreshCopyReason::Typed | FreshCopyReason::Diverged => String::new(),
            FreshCopyReason::Unknown(reason) | FreshCopyReason::HolderUnknown(reason) => {
                reason.clone()
            }
        };
        format!(
            "{}:#{number}:{}:{detail}",
            self.reason.kind(),
            self.new_branch
        )
    }

    /// Where the busy branch is held, finishing a sentence that has just named it: a
    /// listed worktree whose folder is gone still reserves the branch until git forgets that
    /// one worktree.
    fn busy_clause(holder: &git::BranchHolder) -> crate::status_text::StatusText {
        let label = crate::home_path::shorten_home(&holder.worktree.path);
        if std::fs::symlink_metadata(&holder.worktree.path).is_err() {
            crate::status_text![
                " is still reserved by a working copy whose folder is gone (",
                q(label),
                "); running ",
                n(format!(
                    "git worktree remove {}",
                    crate::shell_quote::single_quote(&holder.worktree.path.to_string_lossy())
                )),
                " in the project folder frees it."
            ]
        } else if holder.is_project_folder {
            crate::status_text![" is checked out in the project folder ", q(label), "."]
        } else {
            crate::status_text![" is checked out at ", q(label), "."]
        }
    }
}

/// What is known about the pull request's head commit and the chosen branch
/// name.
enum HeadContainment {
    /// The name is not a local branch, so there is nothing to compare.
    NotLocal,
    /// The local branch contains the head commit (its tip, or behind it).
    Contains,
    /// The local branch does not contain it.
    Lacks,
    /// Git could not say; carries git's reason.
    Unknown(String),
}

/// What the busy-branch check decided for a pull-request create.
enum BusyBranchCheck {
    /// Nothing holds the chosen name (or the check could not run): the attach-or-fetch
    /// path runs unchanged.
    Free,
    /// The pull request's own branch is held elsewhere: make a fresh copy.
    FreshCopy(FreshCopy),
    /// The branch is free and has no commits of its own, only fewer than the
    /// pull request: move it to the pull request's head and reuse it.
    FastForward { old_tip: String, commit: String },
    /// The create was refused and the failure already sent.
    Refused,
}

/// What a create in `project` says once its worktree is ready on the branch
/// `branch_name`, attached to an existing branch or created as a new agent.
fn new_project_agent_status(
    project: &crate::model::Project,
    provider: &crate::model::ProviderKind,
    branch_name: &str,
    attach: BranchAttach,
) -> crate::status_text::StatusText {
    match attach {
        BranchAttach::AttachExisting => crate::status_text![
            "Attached to existing branch ",
            q(branch_name),
            " in project ",
            q(project.name),
            ". The worktree is ready in a fresh session."
        ],
        BranchAttach::CreateNew => crate::status_text![
            "Created ",
            n(provider.as_str()),
            " agent ",
            q(branch_name),
            " in project ",
            q(project.name),
            ". The new worktree is ready in a fresh session."
        ],
    }
}

/// What a pull request create judged of the local branch it may reuse.
struct LocalBranchJudgement {
    /// The pull request's head commit, when it was fetched.
    head_commit: Option<String>,
    /// What the local branch pointed at when it was judged.
    validated_tip: Option<String>,
    /// Whether the local branch contains the head commit.
    containment: HeadContainment,
}

/// Remove the worktree at `worktree`, which this create just made in the
/// repository at `repo`, keeping its branch; kept, and an error that says why,
/// while a worktree is inside it, so nothing made there since is deleted.
/// Blocking: runs git.
fn undo_new_worktree(repo: &Path, worktree: &Path) -> anyhow::Result<()> {
    if let Some(inside) = crate::leftover_folders::worktree_inside(
        worktree,
        Some(repo),
        crate::leftover_folders::OwnGitFile::IsItself,
    ) {
        anyhow::bail!("kept it: {}", inside.plain());
    }
    git::remove_worktree_keep_branch(repo, worktree)
}

/// The note a create leaves when it moved the user's local branch
/// `resolved_name` forward to the head of PR `number`.
fn moved_forward_note(resolved_name: &str, number: u64) -> crate::status_text::StatusText {
    crate::status_text![
        "Moved your local branch ",
        q(resolved_name),
        " forward to the latest commit of PR ",
        n(format!("#{}", number)),
        ", because it had no commits of its own."
    ]
}

/// The pin the review copy `copy` of the pull request `number` of `owner_repo`
/// on `host` (titled `title`, in `state`) carries.
fn review_copy_pin(
    copy: &FreshCopy,
    host: &str,
    owner_repo: &str,
    number: u64,
    title: &str,
    state: &str,
) -> crate::worker::PullRequestPin {
    crate::worker::PullRequestPin {
        host: host.to_string(),
        owner_repo: owner_repo.to_string(),
        number,
        title: title.to_string(),
        state: state.to_string(),
        busy_branch: copy.busy_branch.clone(),
        new_branch: copy.new_branch.clone(),
    }
}

/// A create step refused the create and has already sent the failure.
#[derive(Debug)]
struct FailureSent;

/// The pull request a create fetches: from the repository at `repo_path`, of
/// `owner_repo`, by its `number`.
#[derive(Clone, Copy, Debug)]
struct PrFetch<'a> {
    /// The project's repository.
    repo_path: &'a Path,
    /// The repository the pull request is in, as `owner/repo`.
    owner_repo: &'a str,
    /// The pull request's number.
    number: u64,
}

/// What a create from the pull request `number` (titled `title`) in `project`
/// says once its agent is on the branch `branch_name`.
fn pull_request_created_status(
    project: &crate::model::Project,
    provider: &crate::model::ProviderKind,
    branch_name: &str,
    number: u64,
    title: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Created ",
        n(provider.as_str()),
        " agent ",
        q(branch_name),
        " from PR ",
        n(format!("#{}", number)),
        " (",
        n(title),
        ") in project ",
        q(project.name),
        "."
    ]
}

/// What a fork of the agent `source_label` in `project` says once its agent is
/// on the branch `branch_name`.
fn forked_status(
    project: &crate::model::Project,
    provider: &crate::model::ProviderKind,
    branch_name: &str,
    source_label: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Forked ",
        n(provider.as_str()),
        " agent ",
        q(branch_name),
        " from ",
        q(source_label),
        " in project ",
        q(project.name),
        ". The new worktree starts with the copied uncommitted and untracked changes (gitignored files are not copied) and a fresh session."
    ]
}

/// Who has branch `name` checked out, and the reason git could not say: a failed
/// lookup is not an answer, so the branch is treated as possibly checked out.
fn branch_holder(repo_path: &Path, name: &str) -> (Option<git::BranchHolder>, Option<String>) {
    match git::worktree_holding_branch(repo_path, name) {
        Ok(holder) => (holder, None),
        Err(err) => {
            logger::error(&format!(
                "could not check whether branch \"{name}\" is checked out in {}: {err:#}",
                repo_path.display()
            ));
            (None, Some(format!("{err:#}")))
        }
    }
}

/// Whether no branch has the name `candidate`, locally or on `origin`, and no
/// branch lives below it; a question that cannot be answered counts as taken.
fn branch_name_is_free(repo_path: &Path, candidate: &str) -> bool {
    if git::branch_exists(repo_path, candidate).is_some() {
        return false;
    }
    match git::refs_exist_below(repo_path, candidate) {
        Ok(below) => !below,
        Err(err) => {
            logger::error(&crate::format_whole!(
                "could not check for branches below \"{candidate}\" in {}; passing the name over: {err:#}",
                repo_path.display()
            ));
            false
        }
    }
}

/// What the pull request's own branch needs, given who holds it and whether it has
/// the head commit; the one rule the create and the up-front answers share.
enum HeadBranchVerdict {
    /// The branch is used as it is.
    Free,
    /// The branch is free and has no commits of its own, only fewer than the
    /// pull request: move it to the pull request's head and reuse it.
    FastForward { old_tip: String, commit: String },
    /// The branch is left alone and the pull request goes into a copy.
    Copy(FreshCopyReason),
}

fn head_branch_verdict(
    repo_path: &Path,
    name: &str,
    number: u64,
    head_commit: Option<&str>,
    holder: Option<git::BranchHolder>,
    holder_failed: Option<String>,
    containment: &HeadContainment,
) -> HeadBranchVerdict {
    let needs_copy = holder.is_some()
        || holder_failed.is_some()
        || matches!(
            containment,
            HeadContainment::Lacks | HeadContainment::Unknown(_)
        );
    if !needs_copy {
        return HeadBranchVerdict::Free;
    }
    // A free branch with nothing of its own on it is the pull request a few
    // commits ago: move it up and use it, no copy.
    let mut reason = match (holder, holder_failed, containment) {
        (Some(holder), _, _) => Some(FreshCopyReason::Busy(holder)),
        (None, Some(failure), _) => Some(FreshCopyReason::HolderUnknown(failure)),
        (None, None, HeadContainment::Unknown(reason)) => {
            Some(FreshCopyReason::Unknown(reason.clone()))
        }
        (None, None, _) => None,
    };
    if reason.is_none()
        && let Some(commit) = head_commit
    {
        match git::branch_behind_commit(repo_path, name, commit) {
            Ok(Some(old_tip)) => {
                return HeadBranchVerdict::FastForward {
                    old_tip,
                    commit: commit.to_string(),
                };
            }
            Ok(None) => {}
            Err(err) => {
                logger::error(&format!(
                    "could not tell whether \"{name}\" is behind the head commit of PR #{number}: {err:#}"
                ));
                reason = Some(FreshCopyReason::Unknown(format!("{err:#}")));
            }
        }
    }
    HeadBranchVerdict::Copy(reason.unwrap_or(FreshCopyReason::Diverged))
}

/// The tail of every review copy warning: the copy it needs and what a push
/// from it does, after `why` the branch cannot be used as it is.
fn review_copy_warning_after(
    why: crate::status_text::StatusText,
    number: u64,
    new_branch: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        why,
        " Creating this agent from PR ",
        n(format!("#{}", number)),
        " needs a separate review copy on ",
        q(new_branch),
        ", and pushes from this agent would land on ",
        q(new_branch),
        ", not on the pull request."
    ]
}

/// The warning shown beside the agreement to `copy`: why the branch was left
/// alone, and what the copy means for a push.
fn review_copy_warning(copy: &FreshCopy, number: u64) -> crate::status_text::StatusText {
    let why = match &copy.reason {
        FreshCopyReason::Busy(holder) => {
            crate::status_text![
                "Branch ",
                q(&copy.busy_branch),
                FreshCopy::busy_clause(holder)
            ]
        }
        FreshCopyReason::Diverged => crate::status_text![
            "Branch ",
            q(&copy.busy_branch),
            " has diverged from the pull request: each has commits the other lacks."
        ],
        FreshCopyReason::Unknown(reason) => crate::status_text![
            "dux could not check whether branch ",
            q(&copy.busy_branch),
            format!(
                " holds the pull request's latest commit ({}).",
                reason.trim_end_matches('.')
            )
        ],
        FreshCopyReason::HolderUnknown(reason) => crate::status_text![
            "dux could not check whether branch ",
            q(&copy.busy_branch),
            format!(
                " is checked out elsewhere ({}).",
                reason.trim_end_matches('.')
            )
        ],
        FreshCopyReason::Typed => crate::status_text![
            "The name ",
            q(&copy.new_branch),
            " is a review copy of branch ",
            q(&copy.busy_branch),
            "."
        ],
    };
    review_copy_warning_after(why, number, &copy.new_branch)
}

/// Where the user gives the agreement to a review copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgreementChannel {
    /// The command line's `--review-copy` flag.
    CommandLineFlag,
    /// A dialog's Create a review copy box.
    DialogBox,
}

/// How a refusal made before the project exists says to give the agreement: the
/// command line's flag, or a dialog's box and then Clone and create (or Add this folder).
pub(crate) fn review_copy_how_before(
    channel: AgreementChannel,
    mode: crate::clone_project::CloneMode,
) -> &'static str {
    use crate::clone_project::CloneMode;
    match (channel, mode) {
        (AgreementChannel::CommandLineFlag, _) => review_copy_how(channel),
        (AgreementChannel::DialogBox, CloneMode::Clone) => {
            " To go ahead anyway, tick Create a review copy and press Clone and create again."
        }
        (AgreementChannel::DialogBox, CloneMode::AddExisting) => {
            " To go ahead anyway, tick Create a review copy and press Add this folder as a \
             project again."
        }
    }
}

/// How a refusal for want of agreement says to give it: the command line's
/// flag, or a dialog's box.
pub(crate) fn review_copy_how(channel: AgreementChannel) -> &'static str {
    match channel {
        AgreementChannel::CommandLineFlag => {
            " To go ahead anyway, run the command again with --review-copy."
        }
        AgreementChannel::DialogBox => {
            " To go ahead anyway, tick Create a review copy and create the agent again."
        }
    }
}

fn needed(
    kind: &str,
    branch: &str,
    copy_branch: String,
    warning: &crate::status_text::StatusText,
) -> crate::status_text::ReviewCopyOutlook {
    crate::status_text::ReviewCopyOutlook::Needed {
        reason: kind.to_string(),
        branch: branch.to_string(),
        copy_branch,
        warning: warning.segments().map_or_default(<[_]>::to_vec),
    }
}

/// Whether nothing is at the folder a worktree of `candidate` would get. Only
/// a folder that is certainly absent is free.
pub(crate) fn worktree_folder_is_free(
    worktrees_root: &Path,
    project_name: &str,
    candidate: &str,
) -> bool {
    let folder = git::managed_worktree_path(worktrees_root, project_name, candidate);
    match std::fs::symlink_metadata(&folder) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Ok(_) => false,
        Err(err) => {
            logger::error(&format!(
                "could not check the folder {} for \"{candidate}\"; passing the name over: {err:#}",
                folder.display()
            ));
            false
        }
    }
}

/// The refusal for a pull request whose branch needs a copy when every name up to
/// the limit is taken; `taken` finishes the clause on why the branch cannot be used.
fn no_free_review_name(
    taken: crate::status_text::StatusText,
    branch: &str,
    number: u64,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Branch ",
        q(branch),
        taken,
        " and every name up to ",
        q(review_name(branch, REVIEW_NAME_LIMIT)),
        " is taken. Type another name for the agent from PR ",
        n(format!("#{}", number)),
        "."
    ]
}

/// How the branch's trouble ends the clause in [`no_free_review_name`].
fn taken_clause(reason: &FreshCopyReason) -> crate::status_text::StatusText {
    match reason {
        FreshCopyReason::Busy(holder) => crate::status_text![
            " is checked out at ",
            q(crate::home_path::shorten_home(&holder.worktree.path))
        ],
        FreshCopyReason::Diverged => {
            crate::status_text![" does not contain the pull request's head commit"]
        }
        FreshCopyReason::Unknown(reason) => crate::status_text![format!(
            ": dux could not check whether it holds the pull request's latest commit ({reason})"
        )],
        FreshCopyReason::HolderUnknown(reason) => crate::status_text![format!(
            ": dux could not check whether it is checked out elsewhere ({reason})"
        )],
        FreshCopyReason::Typed => crate::status_text![" has a review copy name"],
    }
}

fn no_free_name(
    kind: &str,
    branch: &str,
    message: &crate::status_text::StatusText,
) -> crate::status_text::ReviewCopyOutlook {
    crate::status_text::ReviewCopyOutlook::NoFreeName {
        reason: kind.to_string(),
        branch: branch.to_string(),
        message: message.segments().map_or_default(<[_]>::to_vec),
    }
}

/// Whether a clone will need a review copy for a pull request: exactly when its
/// head branch is the default one the clone checks out; `name_free` answers for a copy name.
pub(crate) fn clone_review_copy_outlook(
    head_branch: &str,
    default_branch: Option<&str>,
    number: u64,
    name_free: &dyn Fn(&str) -> bool,
) -> crate::status_text::ReviewCopyOutlook {
    use crate::status_text::ReviewCopyOutlook;
    let Some(default_branch) = default_branch else {
        return ReviewCopyOutlook::Unknown;
    };
    if default_branch != head_branch {
        return ReviewCopyOutlook::NotNeeded;
    }
    let taken = crate::status_text![" will be checked out in the project folder"];
    let Some(copy_branch) = (1..=REVIEW_NAME_LIMIT)
        .map(|n| review_name(head_branch, n))
        .find(|candidate| name_free(candidate))
    else {
        return no_free_name(
            BUSY_KIND,
            head_branch,
            &no_free_review_name(taken, head_branch, number),
        );
    };
    let why = crate::status_text![
        "Branch ",
        q(head_branch),
        " will be checked out in the project folder dux clones into."
    ];
    let warning = review_copy_warning_after(why, number, &copy_branch);
    needed(BUSY_KIND, head_branch, copy_branch, &warning)
}

/// Whether a typed name for a pull request is a review copy of its head branch:
/// a name spelled like one is, whatever the branch's state; `None` for any other name.
pub fn typed_copy_review_outlook(
    head_branch: &str,
    typed: &str,
    number: u64,
) -> Option<crate::status_text::ReviewCopyOutlook> {
    if typed == head_branch || !is_copy_of(typed, head_branch) {
        return None;
    }
    let copy = FreshCopy {
        busy_branch: head_branch.to_string(),
        reason: FreshCopyReason::Typed,
        new_branch: typed.to_string(),
    };
    Some(needed(
        copy.reason.kind(),
        head_branch,
        typed.to_string(),
        &review_copy_warning(&copy, number),
    ))
}

/// [`typed_copy_review_outlook`] as the create applies it: a branch of the typed
/// name already in the checkout is reused as it is; otherwise the typed name decides.
pub(crate) fn typed_name_review_copy_outlook(
    folder: Option<&Path>,
    head_branch: &str,
    typed: &str,
    number: u64,
) -> crate::status_text::ReviewCopyOutlook {
    if folder.is_some_and(|folder| git::local_branch_exists(folder, typed)) {
        return crate::status_text::ReviewCopyOutlook::NotNeeded;
    }
    typed_copy_review_outlook(head_branch, typed, number)
        .unwrap_or(crate::status_text::ReviewCopyOutlook::NotNeeded)
}

/// Whether adding the checkout at `repo_path` as a project will need a review copy,
/// judged from what the folder holds now; managed worktree folders count as taken.
pub(crate) fn folder_review_copy_outlook(
    repo_path: &Path,
    worktrees_root: &Path,
    head_branch: &str,
    head_commit: Option<&str>,
    number: u64,
) -> crate::status_text::ReviewCopyOutlook {
    use crate::status_text::ReviewCopyOutlook;
    if !git::local_branch_exists(repo_path, head_branch) {
        return ReviewCopyOutlook::NotNeeded;
    }
    let (holder, holder_failed) = branch_holder(repo_path, head_branch);
    let present = head_commit.filter(|commit| git::commit_is_present(repo_path, commit));
    if present.is_none() && holder.is_none() && holder_failed.is_none() {
        return ReviewCopyOutlook::Unknown;
    }
    let containment = match present {
        None => {
            HeadContainment::Unknown("the pull request's head commit is not in the folder".into())
        }
        Some(commit) => match git::branch_contains_commit(repo_path, commit, head_branch) {
            Ok(true) => HeadContainment::Contains,
            Ok(false) => HeadContainment::Lacks,
            Err(err) => HeadContainment::Unknown(format!("{err:#}")),
        },
    };
    let reason = match head_branch_verdict(
        repo_path,
        head_branch,
        number,
        present,
        holder,
        holder_failed,
        &containment,
    ) {
        HeadBranchVerdict::Free | HeadBranchVerdict::FastForward { .. } => {
            return ReviewCopyOutlook::NotNeeded;
        }
        HeadBranchVerdict::Copy(reason) => reason,
    };
    let project_name = crate::wire::display_project_name("", &repo_path.to_string_lossy());
    let Some(new_branch) = (1..=REVIEW_NAME_LIMIT)
        .map(|n| review_name(head_branch, n))
        .find(|candidate| {
            branch_name_is_free(repo_path, candidate)
                && worktree_folder_is_free(worktrees_root, &project_name, candidate)
        })
    else {
        return no_free_name(
            reason.kind(),
            head_branch,
            &no_free_review_name(taken_clause(&reason), head_branch, number),
        );
    };
    let copy = FreshCopy {
        busy_branch: head_branch.to_string(),
        reason,
        new_branch,
    };
    needed(
        copy.reason.kind(),
        head_branch,
        copy.new_branch.clone(),
        &review_copy_warning(&copy, number),
    )
}

struct CreatePlanContext<'a> {
    paths: &'a DuxPaths,
    config: &'a Config,
    worker_tx: &'a Sender<WorkerEvent>,
    create_key: &'a str,
    creation_notes: &'a mut Vec<crate::status_text::StatusText>,
    worktrees: &'a crate::worktree_ops::WorktreeOps,
    moves: &'a crate::checkout_move::CheckoutMoveGuard,
    /// The bound on the pull and the pull request fetches the create runs
    /// (`[git] network_timeout_seconds`), `None` for no limit.
    network_timeout: Option<std::time::Duration>,
    /// The name the create has settled on, once it has one, so a failure from
    /// there on can say which agent it was about.
    attempted_name: Option<String>,
    /// The resume start the engine's one resume decision gave this create;
    /// only one that adopts an existing worktree resumes.
    resume_start: crate::model::ConversationStart,
    /// The record the create claimed for the worktree it last asked git to make.
    claimed_record: std::cell::Cell<Option<crate::storage::WorktreeRecordId>>,
}

/// Whether a new agent attaches to a branch that already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchAttach {
    /// Use the existing branch of that name.
    AttachExisting,
    /// Start a new branch.
    CreateNew,
}

/// Whether a create pulls the project's leading branch first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreCreatePull {
    /// Pull before the worktree is made.
    PullFirst,
    /// Make the worktree from the branch as it is.
    Skip,
}

/// Whether a create copies the project checkout's uncommitted changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UncommittedCopy {
    /// Copy them into the new worktree.
    CopyIntoAgent,
    /// Leave them in the project checkout only.
    LeaveInProject,
}

/// How many made-up names a create tries before giving up on finding one
/// that is not a branch yet.
const GENERATED_NAME_ATTEMPTS: usize = 16;

/// A name from `generate` that `taken` does not refuse, tried at most
/// [`GENERATED_NAME_ATTEMPTS`] times; `None` when every one was taken.
fn free_generated_name(
    mut generate: impl FnMut() -> String,
    taken: impl Fn(&str) -> bool,
) -> Option<String> {
    (0..GENERATED_NAME_ATTEMPTS)
        .map(|_| generate())
        .find(|name| !taken(name))
}

/// Whether a made-up `name` cannot be used: it is a branch already, or the
/// folder its worktree would get is already there.
fn generated_name_is_taken(
    repo_path: &Path,
    worktrees_root: &Path,
    project_name: &str,
    name: &str,
) -> bool {
    git::branch_exists(repo_path, name).is_some()
        || git::directory_presence(&git::managed_worktree_path(
            worktrees_root,
            project_name,
            name,
        )) == git::DirectoryPresence::Present
}

/// Why a create made nothing when the record of its worktree could not be written.
const UNRECORDED_WORKTREE_REFUSAL: &str = "dux could not write down the new worktree in its \
     database, so it made nothing. Check that the disk has room and dux.log for why, then try \
     again.";

/// The refusal for a create that asked dux for a name when every name dux made
/// up was taken.
const NO_FREE_GENERATED_NAME: &str = "dux could not find a free name for the new agent: every \
     name it made up is already a branch or a folder. Give the agent a name and try again.";

/// The refusal for a create whose made-up name became a branch while the
/// project was pulled, after it was picked.
fn generated_name_taken_refusal(name: &str) -> crate::status_text::StatusText {
    crate::status_text![
        "The name dux picked for the new agent, ",
        q(name),
        ", became a branch while the project was being pulled, so nothing was created. Try \
         again, or give the agent a name."
    ]
}

/// The refusal for a create whose name is an existing branch nobody agreed to
/// attach to.
pub(crate) fn existing_branch_refusal(name: &str) -> crate::status_text::StatusText {
    crate::status_text![
        "A branch named ",
        q(name),
        " already exists. Creating this agent would attach to that branch's history. Confirm \
         to attach, or pick a different name."
    ]
}

/// Where a new agent's name came from, which decides how a clash is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameOrigin {
    /// The user gave it.
    Typed,
    /// dux made it up because none was given.
    MadeUp,
}

/// Whether a branch that already has the agent's name refuses the create.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreshBranch {
    /// A clone's first agent: a branch of that name is refused.
    Required,
    /// An ordinary create: an existing branch may be attached to.
    MayExist,
}

/// Test builds only: the worktree step of a create of `name` on its existing branch,
/// as one runs when a folder appears at its path after the create checked it was free.
#[cfg(test)]
pub(crate) fn make_existing_branch_worktree_for_tests(
    paths: &DuxPaths,
    project: &crate::model::Project,
    name: &str,
) -> anyhow::Result<(String, PathBuf)> {
    let (worker_tx, _rx) = std::sync::mpsc::channel();
    let config = crate::test_provider::harmless_config();
    let registries = CreateJobRegistries::default();
    let mut notes = Vec::new();
    let context = CreatePlanContext {
        paths,
        config: &config,
        worker_tx: &worker_tx,
        create_key: "create-1",
        creation_notes: &mut notes,
        worktrees: &registries.worktrees,
        moves: &registries.moves,
        network_timeout: None,
        attempted_name: None,
        resume_start: crate::model::ConversationStart::Fresh,
        claimed_record: std::cell::Cell::new(None),
    };
    context.make_worktree(
        project,
        name,
        crate::storage::WorktreeBranchOrigin::Attached,
        |claim| {
            git::create_worktree_existing_branch_claimed(
                Path::new(&project.path),
                &paths.worktrees_root,
                &project.name,
                name,
                claim,
            )
        },
    )
}

impl CreatePlanContext<'_> {
    /// Hold `path` for this create, from before `git worktree add` until the create
    /// ends; refused once a removal has claimed the path.
    fn claim_worktree_path(&self, path: &Path) -> anyhow::Result<()> {
        self.worktrees
            .hold_as(
                crate::worktree_ops::HoldOwner::CreateOp(self.create_key.to_string()),
                path,
                crate::worktree_ops::WorktreeOpKind::CreateAgent,
            )
            .map_err(|refused| {
                anyhow::anyhow!(refused.sentence("create an agent there").to_string())
            })
    }

    /// Makes the agent's worktree with `make`, whose claim holds the path and records the
    /// worktree before git runs; a record that cannot be written refuses the claim.
    fn make_worktree(
        &self,
        project: &crate::model::Project,
        branch: &str,
        branch_origin: crate::storage::WorktreeBranchOrigin,
        make: impl FnOnce(&dyn Fn(&Path) -> anyhow::Result<()>) -> anyhow::Result<(String, PathBuf)>,
    ) -> anyhow::Result<(String, PathBuf)> {
        let claimed = std::cell::Cell::new(None);
        let claim = |path: &Path| -> anyhow::Result<()> {
            self.claim_worktree_path(path)?;
            let path_text = path.to_string_lossy();
            let in_root = path
                .strip_prefix(&self.paths.worktrees_root)
                .ok()
                .map(|rest| rest.to_string_lossy().into_owned());
            let id = crate::storage::SessionStore::open_live(&self.paths.sessions_db_path)
                .and_then(|store| {
                    store.claim_worktree_record(&crate::storage::NewWorktreeRecord {
                        project: crate::storage::RecordProject {
                            id: &project.id,
                            name: Some(&project.name),
                            path: Some(&project.path),
                        },
                        path: &path_text,
                        path_in_root: in_root.as_deref(),
                        branch: Some(branch),
                        branch_origin: Some(branch_origin),
                    })
                })
                .map_err(|err| err.context(UNRECORDED_WORKTREE_REFUSAL))?;
            claimed.set(Some((id, path.to_path_buf())));
            self.claimed_record.set(Some(id));
            Ok(())
        };
        let answer = make(&claim);
        if let Some((id, path)) = claimed.take() {
            settle_claimed_worktree(
                &self.paths.sessions_db_path,
                id,
                &path,
                answer.as_ref().ok().map(|(_, made_at)| made_at.as_path()),
                Path::new(&project.path),
            );
        }
        answer
    }

    /// A fork's worktree, on a new branch `name` at the source's `head`.
    fn make_fork_worktree(
        &self,
        project: &crate::model::Project,
        repo_path: &Path,
        head: &str,
        name: &str,
    ) -> anyhow::Result<(String, PathBuf)> {
        self.make_worktree(
            project,
            name,
            crate::storage::WorktreeBranchOrigin::Created,
            |claim| {
                git::create_worktree_from_start_point_claimed(
                    repo_path,
                    &self.paths.worktrees_root,
                    &project.name,
                    Some(head),
                    Some(name),
                    claim,
                )
            },
        )
    }

    fn refuse_standalone_plan(&mut self) -> Option<ManagedCreatePlan> {
        logger::error("standalone create reached managed provisioning");
        self.send_failure(
            "Could not create the standalone agent: dux took the wrong internal path. Nothing was created and no folder was touched. Please report this with the contents of dux.log."
                .to_string(),
        );
        None
    }

    fn plan(&mut self, request: CreateAgentRequest) -> Option<ManagedCreatePlan> {
        match request {
            CreateAgentRequest::Standalone { .. }
            | CreateAgentRequest::StandaloneInNewFolder { .. } => self.refuse_standalone_plan(),
            CreateAgentRequest::NewProject {
                project,
                custom_name,
                use_existing_branch,
                pull_before_create,
                copy_uncommitted_changes,
                cloned,
            } => self.plan_new_project(
                project,
                custom_name,
                if use_existing_branch {
                    BranchAttach::AttachExisting
                } else {
                    BranchAttach::CreateNew
                },
                if pull_before_create {
                    PreCreatePull::PullFirst
                } else {
                    PreCreatePull::Skip
                },
                if copy_uncommitted_changes {
                    UncommittedCopy::CopyIntoAgent
                } else {
                    UncommittedCopy::LeaveInProject
                },
                if cloned.is_some() {
                    FreshBranch::Required
                } else {
                    FreshBranch::MayExist
                },
            ),
            CreateAgentRequest::PullRequest {
                project,
                host,
                owner_repo,
                number,
                title,
                state,
                head_branch,
                custom_name,
                use_existing_branch,
                review_copy,
                ask_id,
                agents,
                cloned: _,
            } => self.plan_pull_request(
                &project,
                &host,
                &owner_repo,
                number,
                &title,
                &state,
                &head_branch,
                custom_name,
                if use_existing_branch {
                    BranchAttach::AttachExisting
                } else {
                    BranchAttach::CreateNew
                },
                &review_copy,
                ask_id.as_deref(),
                &agents,
            ),
            CreateAgentRequest::ForkSession {
                project,
                source_session,
                source_label,
                custom_name,
            } => self.plan_fork_session(project, &source_session, &source_label, custom_name),
            CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path,
                branch_name,
                custom_name,
            } => self.plan_existing_worktree(&project, worktree_path, branch_name, custom_name),
            CreateAgentRequest::ExternalWorktree {
                project,
                worktree_path,
                branch_name: _,
                custom_name,
                agents,
                projects,
            } => self.plan_external_worktree(
                &project,
                &worktree_path,
                custom_name,
                &agents,
                &projects,
            ),
        }
    }

    /// Report the create failed, naming no agent it was making.
    fn send_unnamed_failure(&self, message: impl Into<crate::status_text::StatusText>) {
        let _ = self.worker_tx.send(WorkerEvent::CreateAgentFailed {
            status_op_id: self.create_key.to_string(),
            attempted_name: None,
            message: message.into(),
        });
    }

    fn send_failure(&self, message: impl Into<crate::status_text::StatusText>) {
        let _ = self.worker_tx.send(WorkerEvent::CreateAgentFailed {
            status_op_id: self.create_key.to_string(),
            attempted_name: self.attempted_name.clone(),
            message: message.into(),
        });
    }

    /// Refuse the create, before any branch is made or fetched, when the folder a
    /// new worktree named `name` would get is being removed or is already there.
    fn refuse_occupied_folder(&self, project_name: &str, name: &str) -> bool {
        let folder = git::managed_worktree_path(&self.paths.worktrees_root, project_name, name);
        if let Err(refused) = self.worktrees.hold_as(
            crate::worktree_ops::HoldOwner::CreateOp(self.create_key.to_string()),
            &folder,
            crate::worktree_ops::WorktreeOpKind::CreateAgent,
        ) {
            self.send_failure(refused.sentence("create an agent there"));
            return true;
        }
        if git::directory_presence(&folder) != git::DirectoryPresence::Present {
            return false;
        }
        logger::info(&format!(
            "refused to create agent \"{name}\": {} is already there",
            folder.display()
        ));
        self.send_failure(crate::working_copy::occupied_folder_refusal(
            &folder,
            "Move or remove it, or give the agent another name.",
        ));
        true
    }

    fn send_progress(&self, message: impl Into<crate::status_text::StatusText>) {
        let _ = self.worker_tx.send(WorkerEvent::CreateAgentProgress {
            status_op_id: self.create_key.to_string(),
            message: message.into(),
        });
    }

    /// Pulls the leading branch before a create; answers the divergence when both the
    /// local branch and origin's copy moved on, which the caller turns into where the
    /// agent starts only when the agent is made from the leading branch.
    fn try_pre_create_pull(
        &mut self,
        project: &crate::model::Project,
        repo_path: &Path,
        leading_branch: &str,
    ) -> Option<git::Divergence> {
        self.send_progress(crate::status_text![
            "Pulling latest changes for project ",
            q(project.name),
            " before creating the agent..."
        ]);
        if let Err(err) = git::switch_branch_if_needed(repo_path, leading_branch, self.moves) {
            logger::error(&format!(
                "pre-create branch switch failed for {}: {err}",
                project.path
            ));
            self.creation_notes.push(crate::status_text![
                "Warning: could not switch the project checkout to ",
                q(leading_branch),
                ": ",
                git::failure_reason(&err),
                " The agent starts from the local branch state."
            ]);
            return None;
        }
        match git::has_origin_remote(repo_path) {
            // A base origin does not have (a project added on a local branch) has nothing
            // to pull: steady state, not a failure; a failure to ask origin still pulls.
            Ok(true)
                if matches!(
                    git::origin_has_branch(
                        repo_path,
                        leading_branch,
                        self.network_timeout,
                        // Asked only because the user ticked "pull before
                        // creating" and pressed create.
                        git::StartedBy::User,
                    ),
                    Ok(false)
                ) =>
            {
                logger::info(&format!(
                    "skipping pre-create pull for {}: origin has no branch \"{leading_branch}\"",
                    project.path
                ));
            }
            Ok(true) => {
                match git::pull_for_new_agent(
                    repo_path,
                    leading_branch,
                    self.moves,
                    self.network_timeout,
                    git::StartedBy::User,
                ) {
                    Ok(git::PulledBase::Local) => {}
                    Ok(git::PulledBase::Diverged(divergence)) => return Some(divergence),
                    Err(git::PullFailure::Fetch(err)) => {
                        logger::error(&crate::format_whole!(
                            "pre-create fetch failed for {}: {err:#}",
                            project.path
                        ));
                        self.creation_notes.push(crate::status_text![
                            "Warning: could not fetch ",
                            q(leading_branch),
                            " from origin, so the agent starts from the local branch as it is. Check that origin can be reached and that you are signed in to it, then pull the project yourself; the details are in dux.log."
                        ]);
                    }
                    Err(git::PullFailure::Refused(blocker, err)) => {
                        logger::error(&crate::format_whole!(
                            "pre-create pull refused for {}: {err:#}",
                            project.path
                        ));
                        self.creation_notes.push(refused_pull_note(
                            blocker,
                            leading_branch,
                            repo_path,
                        ));
                    }
                    Err(git::PullFailure::FastForward(err)) => {
                        logger::error(&crate::format_whole!(
                            "pre-create pull failed for {}: {err:#}",
                            project.path
                        ));
                        self.creation_notes.push(crate::status_text![
                            "Warning: could not bring ",
                            q(leading_branch),
                            " up to date with origin, so the agent starts from the local branch as it is. Look at the details in dux.log, fix what git reports (for example a local file that the update would overwrite), then pull the project yourself from a terminal on it."
                        ]);
                    }
                }
            }
            Ok(false) => logger::info(&format!(
                "skipping pre-create pull for {}: no origin remote",
                project.path
            )),
            Err(err) => {
                logger::error(&crate::format_whole!(
                    "pre-create origin check failed for {}: {err:#}",
                    project.path
                ));
                self.creation_notes.push(
                    "Warning: dux could not run git to check whether the project has an origin \
                     remote, so nothing was pulled and the agent starts from the local branch \
                     state. dux.log has the details."
                        .into(),
                );
            }
        }
        None
    }

    /// Where a new branch in a diverged project starts, said in the create's notes: the
    /// local `leading_branch` when the create copies uncommitted changes and the checkout
    /// has some (answers `None`), otherwise origin's commit (answers it). An attach never
    /// asks, because it checks out the branch it names.
    fn start_for_diverged(
        &mut self,
        project: &crate::model::Project,
        leading_branch: &str,
        divergence: git::Divergence,
        uncommitted: UncommittedCopy,
    ) -> Option<String> {
        if uncommitted == UncommittedCopy::CopyIntoAgent {
            match git::uncommitted_changes_to_copy(Path::new(&project.path)) {
                Ok(false) => {}
                Ok(true) => {
                    logger::info(&format!(
                        "pre-create pull for {}: {leading_branch} and origin diverged, and the agent starts from {leading_branch} so the uncommitted changes can be copied",
                        project.path
                    ));
                    self.creation_notes
                        .push(local_start_for_copy_notice(leading_branch, &divergence));
                    return None;
                }
                Err(error) => {
                    logger::warn(&crate::format_whole!(
                        "could not tell whether {} has uncommitted changes: {error:#}",
                        project.path
                    ));
                    self.creation_notes.push(crate::status_text![
                        "Any uncommitted changes were not copied: dux could not tell whether the project checkout has some, so the agent started from origin's latest commit of ",
                        q(leading_branch),
                        ". They are still in the project checkout; the details are in dux.log."
                    ]);
                }
            }
        }
        logger::info(&format!(
            "pre-create pull for {}: {leading_branch} and origin diverged, so the agent starts at origin's {}",
            project.path, divergence.origin_tip
        ));
        self.creation_notes
            .push(diverged_start_notice(leading_branch, &divergence));
        Some(divergence.origin_tip)
    }

    fn create_new_project_worktree(
        &self,
        project: &crate::model::Project,
        repo_path: &Path,
        leading_branch: &str,
        resolved_name: &str,
        branch: BranchAttach,
        start_commit: Option<&str>,
    ) -> Option<(String, PathBuf)> {
        let attach_existing = branch == BranchAttach::AttachExisting;
        let branch_origin = if attach_existing {
            crate::storage::WorktreeBranchOrigin::Attached
        } else {
            crate::storage::WorktreeBranchOrigin::Created
        };
        let result = self.make_worktree(project, resolved_name, branch_origin, |claim| {
            if attach_existing {
                git::create_worktree_existing_branch_claimed(
                    repo_path,
                    &self.paths.worktrees_root,
                    &project.name,
                    resolved_name,
                    claim,
                )
            } else {
                git::create_worktree_from_start_point_claimed(
                    repo_path,
                    &self.paths.worktrees_root,
                    &project.name,
                    Some(start_commit.unwrap_or(leading_branch)),
                    Some(resolved_name),
                    claim,
                )
            }
        });
        match result {
            Ok(worktree) => Some(worktree),
            Err(err) => {
                let operation = if attach_existing {
                    "worktree creation (existing branch)"
                } else {
                    "worktree creation"
                };
                logger::error(&format!("{operation} failed for {}: {err:#}", project.path));
                let action = if attach_existing {
                    "attach to existing branch"
                } else {
                    "create a new worktree"
                };
                self.send_failure(crate::status_text![
                    format!("Failed to {} for project ", action),
                    q(project.name),
                    ": ",
                    git::failure_reason(&err)
                ]);
                None
            }
        }
    }

    /// The name a new agent gets: the typed one, or a made-up one that is replaced if
    /// it is already a branch; `None` (the failure sent) when no made-up name was free.
    fn agent_name_for(
        &self,
        repo_path: &Path,
        project_name: &str,
        custom_name: Option<String>,
    ) -> Option<(String, NameOrigin)> {
        if let Some(name) = custom_name {
            return Some((name, NameOrigin::Typed));
        }
        let taken = |name: &str| {
            generated_name_is_taken(repo_path, &self.paths.worktrees_root, project_name, name)
        };
        let made_up = free_generated_name(git::docker_style_name, taken);
        if made_up.is_none() {
            self.send_failure(NO_FREE_GENERATED_NAME);
        }
        made_up.map(|name| (name, NameOrigin::MadeUp))
    }

    /// Refuse the create when `name` is a branch it may not take, saying why;
    /// answers whether it refused.
    fn refuse_an_existing_branch(
        &self,
        repo_path: &Path,
        name: &str,
        origin: NameOrigin,
        branch: BranchAttach,
        fresh: FreshBranch,
    ) -> bool {
        if git::branch_exists(repo_path, name).is_none() {
            return false;
        }
        // A clone's first agent starts a branch of its own; one that appeared
        // since the clone looked is refused, never attached to.
        if fresh == FreshBranch::Required {
            self.send_failure(
                "a branch with that name already exists in the clone. Pick another name, or \
                 use New agent, which offers to attach to that branch.",
            );
            return true;
        }
        // Attaching to a branch's history is the user's to agree to, so a branch of
        // this name that appeared after the check is refused rather than attached to.
        if branch == BranchAttach::CreateNew {
            self.send_failure(match origin {
                NameOrigin::Typed => existing_branch_refusal(name),
                NameOrigin::MadeUp => generated_name_taken_refusal(name),
            });
            return true;
        }
        false
    }

    fn plan_new_project(
        &mut self,
        project: crate::model::Project,
        custom_name: Option<String>,
        branch: BranchAttach,
        pull: PreCreatePull,
        uncommitted: UncommittedCopy,
        fresh: FreshBranch,
    ) -> Option<ManagedCreatePlan> {
        let repo_path = PathBuf::from(&project.path);
        let leading_branch = project.leading_branch.clone().unwrap_or_else(|| {
            let current =
                (!project.current_branch.is_empty()).then_some(project.current_branch.as_str());
            crate::project_browser::leading_branch_for_project(&repo_path, current)
        });
        let title = custom_name.clone();
        let (resolved_name, origin) =
            self.agent_name_for(&repo_path, &project.name, custom_name)?;
        if self.refuse_occupied_folder(&project.name, &resolved_name) {
            return None;
        }
        let diverged = if pull == PreCreatePull::PullFirst {
            self.try_pre_create_pull(&project, &repo_path, &leading_branch)
        } else {
            None
        };
        if self.refuse_an_existing_branch(&repo_path, &resolved_name, origin, branch, fresh) {
            return None;
        }
        let attach_existing = branch == BranchAttach::AttachExisting;
        let pulled_start = diverged
            .filter(|_| !attach_existing)
            .and_then(|divergence| {
                self.start_for_diverged(&project, &leading_branch, divergence, uncommitted)
            });
        if !attach_existing
            && self.refuse_unbranchable_project(&project, &repo_path, &leading_branch)
        {
            return None;
        }
        self.send_progress(if attach_existing {
            crate::status_text![
                "Attaching to existing branch ",
                q(resolved_name),
                " for project ",
                q(project.name),
                "..."
            ]
        } else {
            crate::status_text![
                "Creating a new worktree for project ",
                q(project.name),
                "..."
            ]
        });
        let attach = if attach_existing {
            BranchAttach::AttachExisting
        } else {
            BranchAttach::CreateNew
        };
        let (branch_name, worktree_path) = self.create_new_project_worktree(
            &project,
            &repo_path,
            &leading_branch,
            &resolved_name,
            attach,
            pulled_start.as_deref(),
        )?;
        let resolved_provider =
            crate::config::resolve_provider(self.config, &project.default_provider);
        let status_message =
            new_project_agent_status(&project, &resolved_provider.provider, &branch_name, attach);
        let pending_copy = project_copy(
            &project,
            repo_path,
            attach_existing.then_some(resolved_name),
            &leading_branch,
            (uncommitted, pulled_start.as_deref()),
        );
        Some(ManagedCreatePlan {
            resolved_provider,
            source_branch: if attach_existing {
                project.current_branch.clone()
            } else {
                leading_branch
            },
            project,
            status_message,
            // Attaching to an existing branch is nowhere on screen, so that arm
            // stays loud; a plain create says only what the new row and pane say.
            status_quiet: if attach_existing {
                crate::statusline::QuietSurfaces::LOUD
            } else {
                ROW_AND_PANE_CREATE_QUIET
            },
            branch_name,
            worktree_path,
            owns_worktree: true,
            title,
            launch_with_resume: false,
            pending_copy,
            status_lead: None,
            pull_request_pin: None,
            worktree: PlannedWorktree::Managed(if attach_existing {
                BranchProvenance::AttachedExisting
            } else {
                BranchProvenance::CreatedByDux
            }),
            moved_forward: None,
        })
    }

    /// Refuse a new branch for `project` when its repository has no commits yet, or
    /// its `leading_branch` no longer exists locally; `true` when it was refused.
    fn refuse_unbranchable_project(
        &self,
        project: &crate::model::Project,
        repo_path: &Path,
        leading_branch: &str,
    ) -> bool {
        if git::repo_commit_state(repo_path) == git::CommitState::Unborn {
            self.send_failure(crate::status_text!["Cannot create agent for ", q(project.name), ": the repository at ", n(repo_path.display()), " has no commits yet. Create an initial commit (for example with git commit --allow-empty -m \"Initial commit\"), then try again."]);
            return true;
        }
        if !git::local_branch_exists(repo_path, leading_branch) {
            self.send_failure(crate::status_text![
                "Cannot create agent for ",
                q(project.name),
                ": leading branch ",
                q(leading_branch),
                " no longer exists locally. Restore that branch or re-add the project."
            ]);
            return true;
        }
        false
    }

    /// Refuse a typed name for the agent from PR `number` that may be checked out
    /// elsewhere: `holder` holds it, or `holder_failed` says why nobody could tell.
    fn refuse_held_typed_branch(
        &self,
        resolved_name: &str,
        number: u64,
        holder: Option<&git::BranchHolder>,
        holder_failed: Option<&str>,
    ) -> bool {
        // A branch that may be checked out elsewhere is not one to build
        // on, and with no answer there is nothing to tell the user it is.
        if let Some(failure) = holder_failed {
            self.send_failure(crate::status_text![
                "dux could not check whether branch ",
                q(resolved_name),
                format!(
                    " is checked out elsewhere ({}). Try again, or choose another name for the agent from PR ",
                    failure.trim_end_matches('.')
                ),
                n(format!("#{}", number)),
                "."
            ]);
            return true;
        }
        if let Some(holder) = holder {
            self.send_failure(crate::status_text![
                "Branch ",
                q(resolved_name),
                " is checked out at ",
                q(crate::home_path::shorten_home(&holder.worktree.path)),
                ". Choose another name for the agent from PR ",
                n(format!("#{}", number)),
                "."
            ]);
            return true;
        }
        false
    }

    /// Refuse a typed name for the agent from PR `number` whose local branch lacks
    /// the head commit, or could not be checked for it, by its `containment`.
    fn refuse_typed_branch_without_head(
        &self,
        resolved_name: &str,
        number: u64,
        containment: &HeadContainment,
    ) -> bool {
        match containment {
            HeadContainment::NotLocal | HeadContainment::Contains => false,
            HeadContainment::Lacks => {
                self.send_failure(crate::status_text![
                    "Branch ",
                    q(resolved_name),
                    " already exists and does not contain the head commit of PR ",
                    n(format!("#{}", number)),
                    ". Choose another name for the agent from PR ",
                    n(format!("#{}", number)),
                    "."
                ]);
                true
            }
            HeadContainment::Unknown(reason) => {
                self.send_failure(crate::status_text![
                    "dux could not check whether branch ",
                    q(resolved_name),
                    " contains the head commit of PR ",
                    n(format!("#{}", number)),
                    format!(
                        ": {}. Choose another name for the agent from PR ",
                        reason.trim_end_matches('.')
                    ),
                    n(format!("#{}", number)),
                    "."
                ]);
                true
            }
        }
    }

    /// Decide the chosen branch name before `git worktree add`: a held branch or one
    /// without the head commit gets an agreed fresh copy, never a silent reuse.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is a separate fact about the pull request create, gathered by the planning step that calls it"
    )]
    fn check_busy_pr_branch(
        &self,
        project: &crate::model::Project,
        repo_path: &Path,
        resolved_name: &str,
        head_branch: &str,
        number: u64,
        agents: &[crate::worker::AgentAtWorktree],
        head_commit: Option<&str>,
        containment: &HeadContainment,
        consent: &crate::worker::ReviewCopyConsent,
        ask_id: Option<&str>,
    ) -> BusyBranchCheck {
        // A lookup that failed is not an answer: a branch that may be checked out is
        // never moved or reused, so on the copy path it counts as unknown.
        let (holder, holder_failed) = branch_holder(repo_path, resolved_name);
        // An agent of the project that already has the pull request's code is the one
        // to point to, whatever name this agent would get.
        if let Some(commit) = head_commit
            && let Some((agent, branch, folder)) =
                Self::agent_with_head_commit(repo_path, agents, head_branch, commit)
        {
            self.send_failure(crate::status_text![
                "Agent ",
                q(agent),
                " already has the code of PR ",
                n(format!("#{}", number)),
                ": its branch ",
                q(branch),
                " at ",
                q(crate::home_path::shorten_home(&folder)),
                " contains the pull request's head commit. Open a new tab in that agent instead of creating a second one."
            ]);
            return BusyBranchCheck::Refused;
        }
        if resolved_name != head_branch {
            if self.refuse_held_typed_branch(
                resolved_name,
                number,
                holder.as_ref(),
                holder_failed.as_deref(),
            ) || self.refuse_typed_branch_without_head(resolved_name, number, containment)
            {
                return BusyBranchCheck::Refused;
            }
            // A name nobody has, spelled like a review copy of the pull request's
            // branch, is one: a push from it lands there, not on the pull request.
            if matches!(containment, HeadContainment::NotLocal)
                && is_copy_of(resolved_name, head_branch)
            {
                let copy = FreshCopy {
                    busy_branch: head_branch.to_string(),
                    reason: FreshCopyReason::Typed,
                    new_branch: resolved_name.to_string(),
                };
                if !consent.covers(&copy.warned(number)) {
                    self.ask_for_review_copy(&copy, number, consent, ask_id);
                    return BusyBranchCheck::Refused;
                }
                return BusyBranchCheck::FreshCopy(copy);
            }
            return BusyBranchCheck::Free;
        }
        let reason = match head_branch_verdict(
            repo_path,
            resolved_name,
            number,
            head_commit,
            holder,
            holder_failed,
            containment,
        ) {
            HeadBranchVerdict::Free => return BusyBranchCheck::Free,
            HeadBranchVerdict::FastForward { old_tip, commit } => {
                return BusyBranchCheck::FastForward { old_tip, commit };
            }
            HeadBranchVerdict::Copy(reason) => reason,
        };
        let free = (1..=REVIEW_NAME_LIMIT)
            .map(|n| review_name(resolved_name, n))
            .find(|candidate| self.review_name_is_free(project, repo_path, candidate));
        let Some(new_branch) = free else {
            self.send_failure(no_free_review_name(
                taken_clause(&reason),
                resolved_name,
                number,
            ));
            return BusyBranchCheck::Refused;
        };
        let copy = FreshCopy {
            busy_branch: resolved_name.to_string(),
            reason,
            new_branch,
        };
        // A copy is a branch of dux's own whose pushes land there, not on the pull
        // request, so it is made only for a user who agreed to this one.
        if !consent.covers(&copy.warned(number)) {
            self.ask_for_review_copy(&copy, number, consent, ask_id);
            return BusyBranchCheck::Refused;
        }
        logger::info(&format!(
            "branch \"{resolved_name}\" of PR #{number} cannot be used as it is; making a fresh copy on \"{}\"",
            copy.new_branch
        ));
        BusyBranchCheck::FreshCopy(copy)
    }

    /// Check, inside the worktree that now holds the reused branch `name`, that it is
    /// the branch judged, moving it forward if it was behind; `Err` refuses the create.
    #[expect(
        clippy::too_many_arguments,
        reason = "the reuse check's every input, handed over once by its one caller"
    )]
    fn confirm_reused_branch(
        repo_path: &Path,
        worktree: &Path,
        name: &str,
        number: u64,
        head_commit: Option<&str>,
        validated_tip: Option<&str>,
        fast_forward: Option<&(String, String)>,
        network_timeout: Option<std::time::Duration>,
    ) -> Result<Option<MovedForward>, crate::status_text::StatusText> {
        let pr = format!("#{number}");
        let changed = || {
            crate::status_text![
                "Branch ",
                q(name),
                " changed while dux was preparing the agent from PR ",
                n(pr.clone()),
                ", so nothing was created. Try again."
            ]
        };
        let head = git::head_commit(worktree).map_err(|err| {
            logger::error(&crate::format_whole!(
                "could not read {}: {err:#}",
                worktree.display()
            ));
            changed()
        })?;
        if let Some((old_tip, commit)) = fast_forward {
            if &head != old_tip {
                return Err(changed());
            }
            git::fast_forward_worktree(worktree, commit).map_err(|err| {
                logger::error(&format!(
                    "could not move \"{name}\" forward to the head of PR {pr}: {err:#}"
                ));
                crate::status_text::StatusText::keeping_output(|| {
                    crate::status_text![
                        "Could not move branch ",
                        q(name),
                        " forward to the latest commit of PR ",
                        n(pr.clone()),
                        format!(
                            ": {err:#}. Nothing was created. Try again, and if the branch keeps changing, choose another name for the agent."
                        )
                    ]
                })
            })?;
            return Ok(Some(MovedForward {
                branch: name.to_string(),
                old_tip: old_tip.clone(),
                commit: commit.clone(),
            }));
        }
        if validated_tip.is_some_and(|judged| judged != head) {
            return Err(changed());
        }
        let commit = match head_commit {
            Some(commit) => commit.to_string(),
            None => git::fetch_pull_request_head_commit(
                repo_path,
                number,
                network_timeout,
                git::StartedBy::User,
            )
            .map_err(|err| {
                crate::status_text::StatusText::keeping_output(|| {
                    crate::status_text!["Failed to fetch PR ", n(pr.clone()), format!(": {err}")]
                })
            })?,
        };
        match git::worktree_head_contains(worktree, &commit) {
            Ok(true) => Ok(None),
            Ok(false) | Err(_) => Err(changed()),
        }
    }

    /// Refuse the create because it needs a review copy nobody agreed to, saying what
    /// the copy costs and putting the question to the surface that made the request.
    fn ask_for_review_copy(
        &self,
        copy: &FreshCopy,
        number: u64,
        consent: &crate::worker::ReviewCopyConsent,
        ask_id: Option<&str>,
    ) {
        let warning = review_copy_warning(copy, number);
        let by_flag = matches!(consent, crate::worker::ReviewCopyConsent::WithheldByFlag);
        let ask = crate::status_text::StatusAsk::ReviewCopy(Box::new(
            crate::status_text::ReviewCopyAsk {
                warned: copy.warned(number),
                warning: warning.segments().map_or_default(<[_]>::to_vec),
                request: ask_id.map(str::to_string),
                by_flag,
                project_id: None,
                pull_request: None,
            },
        ));
        let channel = if by_flag {
            AgreementChannel::CommandLineFlag
        } else {
            AgreementChannel::DialogBox
        };
        self.send_failure(crate::status_text![warning, review_copy_how(channel)].with_ask(ask));
    }

    /// The first agent of the request's project whose branch is the pull request's own
    /// or a review copy of it and holds the head commit, as name, branch and folder.
    fn agent_with_head_commit(
        repo_path: &Path,
        agents: &[crate::worker::AgentAtWorktree],
        head_branch: &str,
        commit: &str,
    ) -> Option<(String, String, PathBuf)> {
        let worktrees = match git::list_worktrees(repo_path) {
            Ok(worktrees) => worktrees,
            Err(err) => {
                logger::error(&crate::format_whole!(
                    "could not list the worktrees of {} to find an agent with the pull request's code: {err:#}",
                    repo_path.display()
                ));
                return None;
            }
        };
        agents.iter().find_map(|agent| {
            std::fs::symlink_metadata(&agent.worktree_path).ok()?;
            let branch = worktrees
                .iter()
                .find(|w| git::same_folder(&w.path, &agent.worktree_path))?
                .branch_name
                .clone()?;
            let at_head = git::branch_tip(repo_path, &branch).ok().as_deref() == Some(commit);
            let has_code = at_head
                || (is_copy_of(&branch, head_branch)
                    && git::branch_contains_commit(repo_path, commit, &branch).ok() == Some(true));
            has_code.then(|| (agent.name.clone(), branch, agent.worktree_path.clone()))
        })
    }

    /// Whether a fresh copy can be made on branch `candidate`: no branch has the name,
    /// none lives below it, and nothing is at the folder its worktree would get.
    fn review_name_is_free(
        &self,
        project: &crate::model::Project,
        repo_path: &Path,
        candidate: &str,
    ) -> bool {
        if !branch_name_is_free(repo_path, candidate) {
            return false;
        }
        worktree_folder_is_free(&self.paths.worktrees_root, &project.name, candidate)
    }

    /// Say what a fresh copy is, once its worktree exists; returns the warning sentence
    /// that leads the final when the copy is behind the busy branch and lacks commits.
    fn announce_fresh_copy(
        &mut self,
        repo_path: &Path,
        copy: &FreshCopy,
    ) -> Option<crate::status_text::StatusText> {
        self.creation_notes.push(crate::status_text![
            "The agent is on its own branch ",
            q(copy.new_branch),
            ", so pushes from it go there, not to the pull request."
        ]);
        if !matches!(copy.reason, FreshCopyReason::Busy(_)) {
            return None;
        }
        let missing = Self::commits_the_copy_lacks(repo_path, copy);
        if missing == 0 {
            return None;
        }
        let commits = if missing == 1 { " commit" } else { " commits" };
        Some(crate::status_text![
            "This copy is missing ",
            n(missing),
            commits,
            " that ",
            q(copy.busy_branch),
            " has and GitHub does not show yet."
        ])
    }

    /// How many commits the busy branch has that its fresh copy lacks, counted only
    /// when the copy is behind it; zero means nothing to warn about, git errors included.
    fn commits_the_copy_lacks(repo_path: &Path, copy: &FreshCopy) -> u32 {
        match git::branch_is_ancestor(repo_path, &copy.new_branch, &copy.busy_branch) {
            Ok(true) => {}
            Ok(false) => {
                logger::info(&format!(
                    "fresh copy \"{}\" is not behind \"{}\", so no commits are counted as missing",
                    copy.new_branch, copy.busy_branch
                ));
                return 0;
            }
            Err(err) => {
                logger::error(&crate::format_whole!(
                    "could not tell whether fresh copy \"{}\" is behind \"{}\": {err:#}",
                    copy.new_branch,
                    copy.busy_branch
                ));
                return 0;
            }
        }
        match git::commits_missing_from(repo_path, &copy.busy_branch, &copy.new_branch) {
            Ok(count) => count,
            Err(err) => {
                logger::error(&crate::format_whole!(
                    "could not count the commits \"{}\" has and its fresh copy \"{}\" lacks: {err:#}",
                    copy.busy_branch,
                    copy.new_branch
                ));
                0
            }
        }
    }

    /// What the pull request `fetch` names makes of local branch `resolved_name`: the
    /// head is fetched first, and `None` means the fetch failed, with the failure sent.
    fn judge_local_branch(
        &self,
        fetch: PrFetch<'_>,
        resolved_name: &str,
        agents: &[crate::worker::AgentAtWorktree],
    ) -> Option<LocalBranchJudgement> {
        let local = git::local_branch_exists(fetch.repo_path, resolved_name);
        // What the branch pointed at when it was judged, so the judgement is only used
        // for that branch: it is checked again when the branch is used.
        let validated_tip = if local {
            git::branch_tip(fetch.repo_path, resolved_name).ok()
        } else {
            None
        };
        if !local && agents.is_empty() {
            return Some(LocalBranchJudgement {
                head_commit: None,
                validated_tip,
                containment: HeadContainment::NotLocal,
            });
        }
        let (commit, containment) =
            self.fetch_head_containment(fetch, local.then_some(resolved_name))?;
        Some(LocalBranchJudgement {
            head_commit: Some(commit),
            validated_tip,
            containment,
        })
    }

    /// Fetch the head commit of the pull request `fetch` names, and say whether the
    /// local branch `local_name` contains it; `None` means the fetch failed.
    fn fetch_head_containment(
        &self,
        fetch: PrFetch<'_>,
        local_name: Option<&str>,
    ) -> Option<(String, HeadContainment)> {
        let PrFetch {
            repo_path,
            owner_repo,
            number,
        } = fetch;
        let commit = match git::fetch_pull_request_head_commit(
            repo_path,
            number,
            self.network_timeout,
            git::StartedBy::User,
        ) {
            Ok(commit) => commit,
            Err(err) => {
                logger::error(&format!(
                    "PR head fetch failed for {owner_repo} #{number}: {err}"
                ));
                self.send_failure(crate::status_text![
                    "Failed to fetch PR ",
                    n(format!("#{}", number)),
                    " from ",
                    n(owner_repo),
                    ": ",
                    git::failure_reason(&err)
                ]);
                return None;
            }
        };
        let Some(resolved_name) = local_name else {
            return Some((commit, HeadContainment::NotLocal));
        };
        let containment = match git::branch_contains_commit(repo_path, &commit, resolved_name) {
            Ok(true) => HeadContainment::Contains,
            Ok(false) => HeadContainment::Lacks,
            Err(err) => {
                logger::error(&format!(
                    "could not check whether \"{resolved_name}\" contains the head commit of PR #{number}: {err:#}"
                ));
                HeadContainment::Unknown(format!("{err:#}"))
            }
        };
        Some((commit, containment))
    }

    /// Say that the create attaches to the existing branch `resolved_name`, or fetch
    /// the pull request `fetch` names into it, as `attach` says; `false` means the fetch failed.
    fn announce_or_fetch_pr_branch(
        &self,
        fetch: PrFetch<'_>,
        project_name: &str,
        resolved_name: &str,
        attach: BranchAttach,
    ) -> bool {
        let PrFetch {
            repo_path,
            owner_repo,
            number,
        } = fetch;
        if attach == BranchAttach::AttachExisting {
            self.send_progress(crate::status_text![
                "Attaching to existing branch ",
                q(resolved_name),
                " for PR ",
                n(format!("#{}", number)),
                " in project ",
                q(project_name),
                "..."
            ]);
            return true;
        }
        self.send_progress(crate::status_text![
            "Fetching PR ",
            n(format!("#{}", number)),
            " from ",
            n(owner_repo),
            " into branch ",
            q(resolved_name),
            "..."
        ]);
        if let Err(err) = git::fetch_pull_request_head(
            repo_path,
            number,
            resolved_name,
            self.network_timeout,
            git::StartedBy::User,
        ) {
            logger::error(&format!(
                "PR worktree fetch failed for {owner_repo} #{number}: {err}"
            ));
            let _ = self.worker_tx.send(WorkerEvent::CreateAgentFailed {
                status_op_id: self.create_key.to_string(),
                attempted_name: Some(resolved_name.to_string()),
                message: crate::status_text![
                    "Failed to fetch PR ",
                    n(format!("#{}", number)),
                    " from ",
                    n(owner_repo),
                    ": ",
                    git::failure_reason(&err)
                ],
            });
            return false;
        }
        true
    }

    /// The worktree for the agent from the pull request `fetch` names, on `resolved_name`;
    /// `None` when it could not be made, with the failure sent and a dux-minted branch deleted.
    fn create_pr_worktree(
        &self,
        fetch: PrFetch<'_>,
        project: &crate::model::Project,
        resolved_name: &str,
        provenance: BranchProvenance,
    ) -> Option<(String, PathBuf)> {
        let PrFetch {
            repo_path,
            owner_repo,
            number,
        } = fetch;
        let project_name = project.name.as_str();
        let branch_origin = crate::storage::WorktreeBranchOrigin::of(provenance)
            .unwrap_or(crate::storage::WorktreeBranchOrigin::Attached);
        match self.make_worktree(project, resolved_name, branch_origin, |claim| {
            git::create_worktree_existing_branch_claimed(
                repo_path,
                &self.paths.worktrees_root,
                project_name,
                resolved_name,
                claim,
            )
        }) {
            Ok(result) => Some(result),
            Err(err) => {
                logger::error(&format!(
                    "PR worktree creation failed for {owner_repo} #{number}: {err:#}"
                ));
                // No worktree exists, so the provenance-driven rollback will not run;
                // only a branch dux minted is deleted here, never one that was there first.
                if provenance == BranchProvenance::CreatedByDux {
                    git::delete_created_branch_best_effort(repo_path, resolved_name);
                }
                let _ = self.worker_tx.send(WorkerEvent::CreateAgentFailed {
                    status_op_id: self.create_key.to_string(),
                    attempted_name: Some(resolved_name.to_string()),
                    message: crate::status_text![
                        "Failed to create a worktree for PR ",
                        n(format!("#{}", number)),
                        " in project ",
                        q(project_name),
                        ": ",
                        git::failure_reason(&err)
                    ],
                });
                None
            }
        }
    }

    /// Confirm the branch `resolved_name` the agent reuses, moving it forward when it
    /// was judged behind and noting it; [`FailureSent`] refuses the create and removes the worktree.
    fn reuse_branch_or_undo(
        &mut self,
        fetch: PrFetch<'_>,
        worktree_path: &Path,
        resolved_name: &str,
        head_commit: Option<&str>,
        validated_tip: Option<&str>,
        fast_forward: Option<&(String, String)>,
    ) -> Result<Option<MovedForward>, FailureSent> {
        match Self::confirm_reused_branch(
            fetch.repo_path,
            worktree_path,
            resolved_name,
            fetch.number,
            head_commit,
            validated_tip,
            fast_forward,
            self.network_timeout,
        ) {
            Ok(moved) => {
                if moved.is_some() {
                    self.creation_notes
                        .push(moved_forward_note(resolved_name, fetch.number));
                }
                Ok(moved)
            }
            Err(sentence) => {
                let undone = undo_new_worktree(fetch.repo_path, worktree_path);
                if let Err(err) = &undone {
                    logger::error(&crate::format_whole!(
                        "could not remove {} after refusing to reuse \"{resolved_name}\": {err:#}",
                        worktree_path.display()
                    ));
                }
                // A take-back that removed nothing and finds no folder there leaves the record
                // to what git registers at the path, as the other take-backs do.
                let folder_gone = undone
                    .is_err()
                    .then(|| registration_of_a_gone_folder(fetch.repo_path, worktree_path))
                    .flatten();
                settle_rolled_back_worktree(
                    &self.paths.sessions_db_path,
                    self.claimed_record.get(),
                    worktree_path,
                    folder_gone,
                );
                self.send_failure(sentence);
                Err(FailureSent)
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the resolved pull request's fields and the create's own choices, each handed through once from the request"
    )]
    fn plan_pull_request(
        &mut self,
        project: &crate::model::Project,
        host: &str,
        owner_repo: &str,
        number: u64,
        title: &str,
        state: &str,
        head_branch: &str,
        custom_name: Option<String>,
        branch: BranchAttach,
        review_copy: &crate::worker::ReviewCopyConsent,
        ask_id: Option<&str>,
        agents: &[crate::worker::AgentAtWorktree],
    ) -> Option<ManagedCreatePlan> {
        let repo_path = PathBuf::from(&project.path);
        // A typed name is the agent's durable title; falling back to the PR head
        // branch means no user-authored name, so the title stays empty.
        let mut agent_title = custom_name.clone();
        let mut resolved_name = custom_name.unwrap_or_else(|| head_branch.to_string());
        // From here on a failure names the agent that was being made.
        self.attempted_name = Some(resolved_name.clone());
        let fetch = PrFetch {
            repo_path: &repo_path,
            owner_repo,
            number,
        };
        let judgement = self.judge_local_branch(fetch, &resolved_name, agents)?;
        let busy = self.check_busy_pr_branch(
            project,
            &repo_path,
            &resolved_name,
            head_branch,
            number,
            agents,
            judgement.head_commit.as_deref(),
            &judgement.containment,
            review_copy,
            ask_id,
        );
        let (fresh_copy, fast_forward) = match busy {
            BusyBranchCheck::Refused => return None,
            BusyBranchCheck::Free => (None, None),
            BusyBranchCheck::FastForward { old_tip, commit } => (None, Some((old_tip, commit))),
            BusyBranchCheck::FreshCopy(copy) => {
                // The copy is named after the branch it actually got, so
                // the sidebar does not show two rows with the busy name.
                resolved_name.clone_from(&copy.new_branch);
                self.attempted_name = Some(resolved_name.clone());
                agent_title = Some(copy.new_branch.clone());
                (Some(copy), None)
            }
        };
        // Only a local branch holding the pull request's head commit is checked out as
        // it is; anything else is fetched from the pull request's head ref, never origin's branch.
        if self.refuse_occupied_folder(&project.name, &resolved_name) {
            return None;
        }
        let branch_for_reuse = fresh_copy.is_none().then_some(branch);
        let (branch_provenance, branch_name, worktree_path, moved_forward) = self
            .provision_pr_worktree(
                fetch,
                project,
                &resolved_name,
                branch_for_reuse,
                &judgement,
                fast_forward.as_ref(),
            )?;
        let (status_lead, pull_request_pin) = fresh_copy.as_ref().map_or((None, None), |copy| {
            let pin = review_copy_pin(copy, host, owner_repo, number, title, state);
            (
                self.announce_fresh_copy(&repo_path, copy),
                Some(Box::new(pin)),
            )
        });
        logger::info(&format!(
            "created PR worktree from {owner_repo} #{number} ({state}) {}",
            gh::pull_request_url(host, owner_repo, number)
        ));
        let resolved_provider =
            crate::config::resolve_provider(self.config, &project.default_provider);
        let status_message = pull_request_created_status(
            project,
            &resolved_provider.provider,
            &branch_name,
            number,
            title,
        );
        Some(ManagedCreatePlan {
            project: project.clone(),
            resolved_provider,
            source_branch: project.current_branch.clone(),
            status_message,
            // Quiet on the web: the new row carries the pull-request chip and its pane
            // launches; a fresh copy's note makes it loud when the job folds the notes in.
            status_quiet: ROW_AND_PANE_CREATE_QUIET,
            branch_name,
            worktree_path,
            owns_worktree: true,
            title: agent_title,
            launch_with_resume: false,
            pending_copy: None,
            status_lead,
            pull_request_pin,
            worktree: PlannedWorktree::Managed(branch_provenance),
            moved_forward,
        })
    }

    fn provision_pr_worktree(
        &mut self,
        fetch: PrFetch<'_>,
        project: &crate::model::Project,
        resolved_name: &str,
        branch_for_reuse: Option<BranchAttach>,
        judgement: &LocalBranchJudgement,
        fast_forward: Option<&(String, String)>,
    ) -> Option<(BranchProvenance, String, PathBuf, Option<MovedForward>)> {
        let local_branch_existed = git::local_branch_exists(fetch.repo_path, resolved_name);
        let attach = match branch_for_reuse {
            Some(branch) if branch == BranchAttach::AttachExisting || local_branch_existed => {
                BranchAttach::AttachExisting
            }
            _ => BranchAttach::CreateNew,
        };
        if !self.announce_or_fetch_pr_branch(fetch, &project.name, resolved_name, attach) {
            return None;
        }
        // Whether the fetch minted the local branch or the worktree add did, dux made
        // it and it is dux's to clean up; only a branch already there is the user's.
        let branch_provenance = if local_branch_existed {
            BranchProvenance::AttachedExisting
        } else {
            BranchProvenance::CreatedByDux
        };
        let (branch_name, worktree_path) =
            self.create_pr_worktree(fetch, project, resolved_name, branch_provenance)?;
        // A branch the user had is used only as it was judged, inside the worktree that
        // now holds it, so what is read there is what the agent gets.
        let moved_forward = if attach == BranchAttach::AttachExisting && branch_for_reuse.is_some()
        {
            self.reuse_branch_or_undo(
                fetch,
                &worktree_path,
                resolved_name,
                judgement.head_commit.as_deref(),
                judgement.validated_tip.as_deref(),
                fast_forward,
            )
            .ok()?
        } else {
            None
        };
        Some((branch_provenance, branch_name, worktree_path, moved_forward))
    }

    /// Say the fork of `source_session` (`source_label`), an agent of
    /// `project`, began, and have git confirm, before anything is read there,
    /// that its folder is what dux believes; the check, kept to ask again
    /// before its changes are copied, or `None` once the refusal is sent.
    fn confirm_fork_source(
        &self,
        project: &crate::model::Project,
        source_session: &AgentSession,
        source_label: &str,
    ) -> Option<crate::engine::FolderCheck> {
        self.send_progress(crate::status_text![
            "Creating a forked worktree from agent ",
            q(source_label),
            "..."
        ]);
        let check =
            crate::engine::FolderCheck::new(source_session, Some(PathBuf::from(&project.path)));
        match check.confirm("fork it") {
            Ok(()) => Some(check),
            Err(refused) => {
                self.send_unnamed_failure(refused.into_prose());
                None
            }
        }
    }

    fn plan_fork_session(
        &self,
        project: crate::model::Project,
        source_session: &AgentSession,
        source_label: &str,
        custom_name: Option<String>,
    ) -> Option<ManagedCreatePlan> {
        Some({
            let Some(custom_name) = custom_name else {
                self.send_unnamed_failure(
                    "Forking an agent requires choosing a name first.".to_string(),
                );
                return None;
            };
            // Forking copies a managed worktree onto a new branch, so a standalone agent has
            // nothing to fork; this keeps a folder path out of the branch machinery below.
            let Some((source_worktree, source_branch_name)) =
                source_session.workspace.project_worktree().map(|worktree| {
                    (
                        PathBuf::from(worktree.worktree_path),
                        worktree.branch_name.to_string(),
                    )
                })
            else {
                self.send_unnamed_failure(crate::status_text!["Agent ", q(source_label), " is a standalone agent, so there is no branch or managed worktree to fork. \
                                 Add its folder as a project if you want several agents working on it, and fork one of those instead."]);
                return None;
            };
            let check = self.confirm_fork_source(&project, source_session, source_label)?;
            let source_head = match git::head_commit(&source_worktree) {
                Ok(head) => head,
                Err(err) => {
                    logger::error(&format!(
                        "failed to resolve HEAD for {}: {err}",
                        source_worktree.display()
                    ));
                    self.send_unnamed_failure(crate::status_text![
                        "Failed to inspect the source worktree for agent ",
                        q(source_label),
                        ": ",
                        git::failure_reason(&err)
                    ]);
                    return None;
                }
            };
            if self.refuse_occupied_folder(&project.name, &custom_name) {
                return None;
            }
            let repo_path = PathBuf::from(&project.path);
            let (branch_name, worktree_path) =
                match self.make_fork_worktree(&project, &repo_path, &source_head, &custom_name) {
                    Ok(result) => result,
                    Err(err) => {
                        logger::error(&format!(
                            "fork worktree creation failed for {}: {err:#}",
                            project.path
                        ));
                        self.send_unnamed_failure(crate::status_text![
                            "Failed to create a forked worktree from agent ",
                            q(source_label),
                            ": ",
                            git::failure_reason(&err)
                        ]);
                        return None;
                    }
                };
            let resolved_provider =
                crate::config::resolve_provider(self.config, &source_session.provider);
            let status_message = forked_status(
                &project,
                &resolved_provider.provider,
                &branch_name,
                source_label,
            );
            // Equal HEADs hold by construction (the worktree was just created
            // from `source_head`); the copy itself runs in the common tail.
            let pending_copy = Some(PendingCopy {
                source: source_worktree,
                source_desc: crate::status_text!["agent ", q(source_label)],
                on_head_mismatch: HeadMismatch::Fail,
                check: Some(check),
            });
            ManagedCreatePlan {
                project,
                resolved_provider,
                source_branch: source_branch_name,
                status_message,
                // Loud: what a fork copied, and what it left behind, is nowhere
                // on screen.
                status_quiet: crate::statusline::QuietSurfaces::LOUD,
                branch_name,
                worktree_path,
                owns_worktree: true,
                // A fork always requires a chosen name; persist it as the
                // agent's durable title.
                title: Some(custom_name),
                launch_with_resume: false,
                pending_copy,
                status_lead: None,
                pull_request_pin: None,
                // A fork always creates a new branch off the source's HEAD.
                worktree: PlannedWorktree::Managed(BranchProvenance::CreatedByDux),
                moved_forward: None,
            }
        })
    }

    fn plan_existing_worktree(
        &self,
        project: &crate::model::Project,
        worktree_path: PathBuf,
        _requested_branch: String,
        custom_name: Option<String>,
    ) -> Option<ManagedCreatePlan> {
        if !self.made_by_dux_now(project, &worktree_path) {
            return None;
        }
        // The branch is what the worktree has checked out, never the name the
        // surface sent: a listing's `detached <sha>` row label is not a branch,
        // and a detached worktree has none to name an agent after.
        let branch_name = match git::current_branch_opt(&worktree_path) {
            Ok(Some(branch_name)) => branch_name,
            Ok(None) => {
                self.send_unnamed_failure(crate::status_text::StatusText::from(
                    crate::route_checks::no_branch_checked_out_prose(
                        &worktree_path.to_string_lossy(),
                    ),
                ));
                return None;
            }
            Err(error) => {
                logger::error(&format!(
                    "failed to read the branch of {}: {error}",
                    worktree_path.display()
                ));
                self.send_unnamed_failure(crate::status_text::StatusText::keeping_output(|| {
                    crate::status_text![
                        "Failed to inspect worktree ",
                        q(worktree_path.display()),
                        format!(": {error}")
                    ]
                }));
                return None;
            }
        };
        let agent_name = custom_name.clone().unwrap_or_else(|| branch_name.clone());
        let resolved_provider =
            crate::config::resolve_provider(self.config, &project.default_provider);
        self.send_progress(crate::status_text![
            "Launching ",
            n(resolved_provider.provider.as_str()),
            " in existing worktree ",
            q(worktree_path.display()),
            "..."
        ]);
        let status_message = crate::status_text![
            "Imported ",
            n(resolved_provider.provider.as_str()),
            " agent ",
            q(agent_name),
            " from existing managed worktree for project ",
            q(project.name),
            "."
        ];
        Some(ManagedCreatePlan {
            project: project.clone(),
            resolved_provider,
            source_branch: branch_name.clone(),
            status_message,
            // Quiet on the web: the new row appears and its pane launches.
            status_quiet: ROW_AND_PANE_CREATE_QUIET,
            branch_name,
            worktree_path,
            owns_worktree: false,
            title: custom_name,
            launch_with_resume: self.resume_start.is_resume(),
            pending_copy: None,
            status_lead: None,
            pull_request_pin: None,
            // Adopting an existing worktree adopts its branch too: it
            // predates the agent and is not dux's to delete.
            worktree: PlannedWorktree::Managed(BranchProvenance::Adopted),
            moved_forward: None,
        })
    }

    /// Whether dux made the worktree at `worktree_path` of `project`, as git and dux's records
    /// have it now, right before an agent is started in it as dux's own; anything else is
    /// refused with a sentence. The listing the request came from may be older than a swap.
    fn made_by_dux_now(&self, project: &crate::model::Project, worktree_path: &Path) -> bool {
        let spelled = worktree_path.to_string_lossy();
        let refusal = match crate::route_checks::check_adopt_worktree(
            project,
            self.paths,
            &[],
            &[],
            &spelled,
        ) {
            Ok(entry) => match entry.made_by {
                crate::worker::WorktreeMaker::Dux => return true,
                crate::worker::WorktreeMaker::Person => crate::status_text![
                    "Worktree ",
                    n(entry.path.display()),
                    " is not one dux made, so dux did not start an agent in it as its own. \
                     Refresh the list and start the agent in it as one of your own."
                ],
                crate::worker::WorktreeMaker::Unknown(doubt) => {
                    crate::status_text::StatusText::from(
                        crate::project_browser::worktree_unavailable_prose(
                            &crate::worker::WorktreeUnavailable::MakerUnknown(doubt),
                            &entry.path,
                            &project.name,
                        ),
                    )
                }
            },
            Err(refused) => crate::status_text::StatusText::from_error(&refused),
        };
        logger::info(&format!(
            "refused adopting worktree {}: {}",
            worktree_path.display(),
            refusal.message()
        ));
        self.send_unnamed_failure(refusal);
        false
    }

    /// The plan for an agent in the person's own worktree at `worktree_path`, run
    /// in place: the worktree is listed and judged again here, as git has it now
    /// and with the `agents` and `projects` the dispatch saw, and nothing is
    /// made, copied or run in it.
    fn plan_external_worktree(
        &mut self,
        project: &crate::model::Project,
        worktree_path: &Path,
        custom_name: Option<String>,
        agents: &[AgentSession],
        projects: &[crate::model::Project],
    ) -> Option<ManagedCreatePlan> {
        let spelled = worktree_path.to_string_lossy();
        let entry = match crate::route_checks::check_adopt_worktree(
            project, self.paths, agents, projects, &spelled,
        ) {
            Ok(entry) => entry,
            Err(refused) => {
                logger::info(&format!(
                    "refused an agent in worktree {}: {refused:#}",
                    worktree_path.display()
                ));
                self.send_unnamed_failure(crate::status_text::StatusText::from_error(&refused));
                return None;
            }
        };
        match entry.made_by {
            crate::worker::WorktreeMaker::Person => {}
            crate::worker::WorktreeMaker::Dux => {
                self.send_unnamed_failure(crate::status_text![
                    "Worktree ",
                    n(entry.path.display()),
                    " is one dux made, so dux did not start an agent in it as your own. \
                     Refresh the list and start the agent in it again."
                ]);
                return None;
            }
            crate::worker::WorktreeMaker::Unknown(doubt) => {
                self.send_unnamed_failure(crate::status_text::StatusText::from(
                    crate::project_browser::worktree_unavailable_prose(
                        &crate::worker::WorktreeUnavailable::MakerUnknown(doubt),
                        &entry.path,
                        &project.name,
                    ),
                ));
                return None;
            }
        }
        let agent_name = custom_name
            .clone()
            .unwrap_or_else(|| entry.branch_name.clone());
        let resolved_provider =
            crate::config::resolve_provider(self.config, &project.default_provider);
        self.send_progress(crate::status_text![
            "Launching ",
            n(resolved_provider.provider.as_str()),
            " in your worktree ",
            n(entry.path.display()),
            "..."
        ]);
        let status_message = crate::status_text![
            "Started ",
            n(resolved_provider.provider.as_str()),
            " agent ",
            q(agent_name),
            " in your worktree ",
            n(entry.path.display()),
            " for project ",
            q(project.name),
            "."
        ];
        let note = crate::project_browser::external_worktree_note_prose(
            &entry.path.to_string_lossy(),
            &entry.branch_name,
            project.startup_command.as_deref(),
        );
        self.creation_notes.push(note.into());
        Some(ManagedCreatePlan {
            project: project.clone(),
            resolved_provider,
            source_branch: project
                .leading_branch
                .clone()
                .unwrap_or_else(|| entry.branch_name.clone()),
            status_message,
            // Loud: the note says what dux leaves undone in the worktree.
            status_quiet: crate::statusline::QuietSurfaces::LOUD,
            branch_name: entry.branch_name,
            worktree_path: entry.path,
            owns_worktree: false,
            title: custom_name,
            launch_with_resume: self.resume_start.is_resume(),
            pending_copy: None,
            status_lead: None,
            pull_request_pin: None,
            worktree: PlannedWorktree::External,
            moved_forward: None,
        })
    }
}

enum CopyHeadCheck {
    Equal,
    Different,
    Failed(anyhow::Error),
}

fn compare_copy_heads(source: &Path, destination: &Path) -> CopyHeadCheck {
    match (git::head_commit(source), git::head_commit(destination)) {
        (Ok(source_head), Ok(destination_head)) if source_head == destination_head => {
            CopyHeadCheck::Equal
        }
        (Ok(_), Ok(_)) => CopyHeadCheck::Different,
        (Err(error), _) | (_, Err(error)) => CopyHeadCheck::Failed(error),
    }
}

/// Whether the create made the agent's worktree, and so takes it back when the
/// create fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeOwnership {
    /// The create made the worktree.
    CreatedByThisJob,
    /// The worktree was there before the create, and outlives its failure.
    Preexisting,
}

fn rollback_managed_create(
    repo_path: &Path,
    session: &AgentSession,
    ownership: WorktreeOwnership,
    rollback: &Rollback,
) {
    if ownership == WorktreeOwnership::CreatedByThisJob
        && let Some(managed) = session.workspace.as_managed()
    {
        rollback_created_worktree(
            repo_path,
            managed,
            &session.id,
            session.created_at,
            Some(rollback),
        );
    }
}

/// Report a create failed, naming no agent it was making.
fn send_create_failed(
    worker_tx: &Sender<WorkerEvent>,
    create_key: &str,
    message: crate::status_text::StatusText,
) {
    let _ = worker_tx.send(WorkerEvent::CreateAgentFailed {
        status_op_id: create_key.to_string(),
        attempted_name: None,
        message,
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "the create job's session, rollback, progress channel and notes, which this step of the copy reads and reports into"
)]
fn handle_copy_mismatch(
    copy: PendingCopy,
    check_error: Option<anyhow::Error>,
    session: &AgentSession,
    repo_path: &Path,
    ownership: WorktreeOwnership,
    worker_tx: &Sender<WorkerEvent>,
    create_key: &str,
    creation_notes: &mut Vec<crate::status_text::StatusText>,
    rollback: &Rollback,
) -> bool {
    match copy.on_head_mismatch {
        HeadMismatch::SkipWithNote { branch } => {
            creation_notes.push(if let Some(error) = check_error { crate::status_text![
                "Uncommitted changes were not copied: dux could not verify the checkout's commit: ",
                git::failure_reason(&error)
            ] } else { crate::status_text!["Uncommitted changes were not copied: the project checkout is not on ", q(branch), "'s commit."] });
            true
        }
        HeadMismatch::Fail => {
            if check_error.is_none() {
                logger::error(&format!(
                    "uncommitted-changes copy aborted: {} is no longer on the commit {} was created from",
                    copy.source.display(),
                    session.directory()
                ));
            }
            rollback_managed_create(repo_path, session, ownership, rollback);
            let message = if let Some(error) = check_error {
                crate::status_text![
                    "Failed to copy uncommitted changes from ",
                    &copy.source_desc,
                    ": could not verify the source worktree's commit: ",
                    git::failure_reason(&error)
                ]
            } else {
                crate::status_text![
                    "Failed to copy uncommitted changes from ",
                    &copy.source_desc,
                    ": the source moved to a different commit during creation."
                ]
            };
            send_create_failed(worker_tx, create_key, message);
            false
        }
    }
}

/// How many skipped paths the creation note names before it counts the rest.
const SKIPPED_PATHS_NAMED: usize = 3;

/// The creation note for paths the uncommitted-changes copy left behind: it names
/// a few and counts the rest, and `dux.log` lists every one.
fn skipped_paths_note(paths: &[String]) -> crate::status_text::StatusText {
    let mut note = crate::status_text![
        "Some paths were not copied (submodules, embedded repositories, or special files): "
    ];
    for (index, path) in paths.iter().take(SKIPPED_PATHS_NAMED).enumerate() {
        if index > 0 {
            note.push(", ");
        }
        note.push_name(path);
    }
    let unnamed = paths.len().saturating_sub(SKIPPED_PATHS_NAMED);
    if unnamed > 0 {
        note.push(format!(", and {unnamed} more (dux.log lists every one)"));
    }
    note.push(".");
    note
}

#[expect(
    clippy::too_many_arguments,
    reason = "the create job's session, rollback, progress channel and notes, which this step of the copy reads and reports into"
)]
fn apply_pending_copy(
    copy: PendingCopy,
    session: &AgentSession,
    repo_path: &Path,
    ownership: WorktreeOwnership,
    worker_tx: &Sender<WorkerEvent>,
    create_key: &str,
    creation_notes: &mut Vec<crate::status_text::StatusText>,
    rollback: &Rollback,
) -> bool {
    let _ = worker_tx.send(WorkerEvent::CreateAgentProgress {
        status_op_id: create_key.to_string(),
        message: crate::status_text![
            "Copying uncommitted and untracked changes from ",
            &copy.source_desc,
            " into the new worktree (gitignored files are not copied)..."
        ],
    });
    let worktree = Path::new(session.directory());
    if let Some(refused) = copy
        .check
        .as_ref()
        .and_then(|check| check.confirm("copy its uncommitted changes").err())
    {
        rollback_managed_create(repo_path, session, ownership, rollback);
        send_create_failed(worker_tx, create_key, refused.into_prose().into());
        return false;
    }
    match compare_copy_heads(&copy.source, worktree) {
        CopyHeadCheck::Equal => match git::copy_uncommitted_changes(&copy.source, worktree) {
            Ok(summary) => {
                if !summary.skipped_paths.is_empty() {
                    logger::warn(&format!(
                        "uncommitted-changes copy into {} skipped {} path(s) (submodules, embedded repositories, or special files): {}",
                        session.directory(),
                        summary.skipped_paths.len(),
                        summary.skipped_paths.join(", ")
                    ));
                    creation_notes.push(skipped_paths_note(&summary.skipped_paths));
                }
                true
            }
            Err(error) => {
                logger::error(&format!(
                    "failed to copy uncommitted changes from {} into {}: {error}",
                    copy.source.display(),
                    session.directory()
                ));
                rollback_managed_create(repo_path, session, ownership, rollback);
                send_create_failed(
                    worker_tx,
                    create_key,
                    crate::status_text![
                        "Failed to copy uncommitted changes from ",
                        &copy.source_desc,
                        format!(": {}", error)
                    ],
                );
                false
            }
        },
        CopyHeadCheck::Different => handle_copy_mismatch(
            copy,
            None,
            session,
            repo_path,
            ownership,
            worker_tx,
            create_key,
            creation_notes,
            rollback,
        ),
        CopyHeadCheck::Failed(error) => {
            logger::error(&format!(
                "uncommitted-changes copy: could not resolve HEAD for {} or {}: {error}",
                copy.source.display(),
                session.directory()
            ));
            handle_copy_mismatch(
                copy,
                Some(error),
                session,
                repo_path,
                ownership,
                worker_tx,
                create_key,
                creation_notes,
                rollback,
            )
        }
    }
}

/// Launch a standalone agent in a caller-owned folder using only global env.
/// It performs no worktree provisioning, and rollback never touches the folder.
#[expect(
    clippy::too_many_arguments,
    reason = "every input of the create job, handed over once by the job that dispatches it"
)]
fn run_create_standalone_agent_job(
    folder: &Path,
    title: &str,
    provider: &crate::model::ProviderKind,
    working_copies: &[crate::worker::WorkingCopy],
    _paths: DuxPaths,
    config: &Config,
    worker_tx: &Sender<WorkerEvent>,
    term_size: (u16, u16),
    create_key: String,
    identity: crate::term_identity::TerminalIdentity,
    gate: &crate::process_sessions::SpawnGate,
) {
    let folder_label = crate::home_path::shorten_home(folder);
    if !folder.is_dir() {
        send_create_failed(
            worker_tx,
            &create_key,
            crate::status_text![
                "Cannot create a standalone agent in ",
                q(folder_label),
                ": that folder does not \
                 exist, or is not a directory dux can read. Pick a folder that is already there, \
                 or start a standalone agent with only a name and dux creates a folder for it."
            ],
        );
        return;
    }
    // Where the folder leads is learned here, so the working copies compare by it.
    let _ = crate::folder_wait::place_now(folder);
    let occupant = {
        let _quiet = crate::folder_wait::ask_nothing();
        crate::standalone_shortcuts::directory_occupant(
            folder,
            working_copies.iter().map(|copy| copy.directory.as_str()),
        )
    };
    if let Some(copy) = occupant.and_then(|index| working_copies.get(index)) {
        send_create_failed(
            worker_tx,
            &create_key,
            working_copy_refusal(folder, &copy.agent_label).into(),
        );
        return;
    }
    let Some(prepared) = prepare_standalone_launch(provider, config, worker_tx, &create_key) else {
        return;
    };
    let session = new_agent_session(
        prepared.provider.clone(),
        AgentWorkspace::Folder(FolderWorkspace::chosen(
            folder.to_string_lossy().to_string(),
        )),
        // Always set: every row label falls back through the branch name, and a
        // standalone agent has none, so a title-less row would be nameless.
        Some(title.to_string()),
        Vec::new(),
    );
    let status_message = crate::status_text![
        "Created standalone agent ",
        q(title),
        " running ",
        n(prepared.provider.as_str()),
        " in ",
        q(folder_label),
        ". \
         dux does not manage a branch or a worktree for it, and never moves or removes a \
         folder you chose."
    ];
    launch_standalone_session(
        session,
        prepared,
        status_message,
        config,
        worker_tx,
        term_size,
        create_key,
        identity,
        gate,
    );
}

/// The refusal of a standalone agent at `folder`, the working copy of agent `label`.
pub(crate) fn working_copy_refusal(folder: &Path, label: &str) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("The folder ")
        .name(crate::home_path::shorten_home(folder))
        .text(" is the working copy of agent ")
        .name(label)
        .text(
            ", and a working copy goes with its agent, so a standalone agent cannot use it. \
             Pick another folder, or open a tab in that agent instead.",
        )
}

/// Whether nothing works in the folder at `path` and no operation holds it but the
/// `own_holds` the asker took, which lets a create take over an abandoned folder.
fn left_folder_unused(
    worktrees: &crate::worktree_ops::WorktreeOps,
    path: &Path,
    own_holds: usize,
) -> bool {
    worktrees.holders(path).len() == own_holds
        && crate::process_sessions::read_process_table_strict()
            .and_then(|table| crate::process_sessions::occupants_of(&table, &[path.to_path_buf()]))
            .is_ok_and(|found| found.is_empty())
}

/// What the name step of a standalone agent in a new folder needs to say
/// whether the create would refuse the name for its folder.
pub struct NewFolderLookup {
    /// The folder new agents' folders are created in.
    pub root: PathBuf,
    /// The agent's name.
    pub name: String,
    /// The agent already recorded at the folder's path, by its label.
    pub recorded_agent: Option<String>,
    /// The paths operations hold.
    pub worktrees: crate::worktree_ops::WorktreeOps,
}

impl std::fmt::Debug for NewFolderLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewFolderLookup")
            .field("root", &self.root)
            .field("name", &self.name)
            .field("recorded_agent", &self.recorded_agent)
            .finish_non_exhaustive()
    }
}

/// Why a create in a new folder would refuse the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewFolderTaken {
    /// It would not.
    No,
    /// Something it would not take over is at the folder's path.
    FolderThere,
    /// This agent is recorded at the folder's path.
    AgentRecorded(String),
}

impl NewFolderLookup {
    /// The answer, by the rules the create applies. Touches the filesystem.
    pub fn taken(&self) -> NewFolderTaken {
        if let Some(agent) = &self.recorded_agent {
            return NewFolderTaken::AgentRecorded(agent.clone());
        }
        let unused = |path: &Path| left_folder_unused(&self.worktrees, path, 0);
        if crate::agent_folders::new_folder_is_taken(&self.root, &self.name, &unused) {
            NewFolderTaken::FolderThere
        } else {
            NewFolderTaken::No
        }
    }
}

/// A standalone agent in a new folder: create `<root>/<name>`, refusing a name
/// whose folder is already there, then run the provider in it.
#[expect(
    clippy::too_many_arguments,
    reason = "every input of the create job, handed over once by the job that planned it"
)]
fn run_create_standalone_agent_in_new_folder_job(
    root: &Path,
    title: &str,
    provider: &crate::model::ProviderKind,
    config: &Config,
    worker_tx: &Sender<WorkerEvent>,
    term_size: (u16, u16),
    create_key: String,
    identity: crate::term_identity::TerminalIdentity,
    gate: &crate::process_sessions::SpawnGate,
    worktrees: &crate::worktree_ops::WorktreeOps,
) {
    // Checked before the folder exists, so a provider that is missing leaves
    // nothing on disk.
    let Some(prepared) = prepare_standalone_launch(provider, config, worker_tx, &create_key) else {
        return;
    };
    // Held until the engine has the agent's record, as a chosen folder is.
    let hold = |path: &Path| {
        worktrees
            .hold_as(
                crate::worktree_ops::HoldOwner::CreateOp(create_key.clone()),
                path,
                crate::worktree_ops::WorktreeOpKind::CreateAgent,
            )
            .map_err(|refused| refused.sentence("create an agent there"))
    };
    let unused = |path: &Path| left_folder_unused(worktrees, path, 1);
    let checks = crate::agent_folders::CreateChecks {
        hold: &hold,
        unused: &unused,
    };
    let created = match crate::agent_folders::create_agent_folder_with(root, title, &checks) {
        Ok(created) => created,
        Err(crate::agent_folders::CreateAgentFolderError::Held(refusal)) => {
            send_create_failed(worker_tx, &create_key, refusal);
            return;
        }
        Err(crate::agent_folders::CreateAgentFolderError::AlreadyThere(path)) => {
            send_create_failed(
                worker_tx,
                &create_key,
                crate::status_text![
                    "The standalone agent was not created at ",
                    q(crate::home_path::shorten_home(&path)),
                    ". A folder with that name is already there. Pick another name."
                ],
            );
            return;
        }
        Err(crate::agent_folders::CreateAgentFolderError::Failed { path, reason }) => {
            send_create_failed(
                worker_tx,
                &create_key,
                crate::status_text![
                    "dux could not create the folder ",
                    q(crate::home_path::shorten_home(&path)),
                    format!(" for the standalone agent, so the agent was not created: {reason}.")
                ],
            );
            return;
        }
    };
    let folder_label = crate::home_path::shorten_home(&created.path);
    let session = new_agent_session(
        prepared.provider.clone(),
        AgentWorkspace::Folder(FolderWorkspace {
            folder_path: created.path.to_string_lossy().to_string(),
            origin: crate::model::FolderOrigin::CreatedByDux(created.identity),
        }),
        Some(title.to_string()),
        Vec::new(),
    );
    let status_message = crate::status_text![
        "Created standalone agent ",
        q(title),
        " running ",
        n(prepared.provider.as_str()),
        " in ",
        q(folder_label),
        ", a new folder dux created for it. Deleting the agent can delete the folder too."
    ];
    launch_standalone_session(
        session,
        prepared,
        status_message,
        config,
        worker_tx,
        term_size,
        create_key,
        identity,
        gate,
    );
}

/// What a standalone launch needs before it touches anything: the resolved
/// provider, checked to be runnable, and the global environment.
struct PreparedStandaloneLaunch {
    provider: crate::model::ProviderKind,
    provider_config: crate::config::ProviderCommandConfig,
    replaced_missing_provider: Option<String>,
    env: Vec<(String, String)>,
}

/// Check the provider can run and resolve the global environment, with no
/// project overlay. `None` after the failure has been reported.
fn prepare_standalone_launch(
    provider: &crate::model::ProviderKind,
    config: &Config,
    worker_tx: &Sender<WorkerEvent>,
    create_key: &str,
) -> Option<PreparedStandaloneLaunch> {
    let resolved = crate::config::resolve_provider(config, provider);
    if let Err(hint) = check_provider_available(&resolved.config) {
        logger::error(&format!(
            "provider {} not found for a standalone create: {hint}",
            resolved.provider.as_str()
        ));
        send_create_failed(worker_tx, create_key, hint);
        return None;
    }
    match crate::config::resolve_agent_env(&config.env, &std::collections::BTreeMap::new()) {
        Ok(env) => Some(PreparedStandaloneLaunch {
            provider: resolved.provider,
            provider_config: resolved.config,
            replaced_missing_provider: resolved.replaced,
            env,
        }),
        Err(err) => {
            send_create_failed(
                worker_tx,
                create_key,
                format!(
                    "Invalid global environment variables, so the standalone agent was not \
                     started: {err:#}"
                )
                .into(),
            );
            None
        }
    }
}

/// How a new agent's first launch starts its conversation: what its provider
/// runs decides, once dux has asked it with what `allowed` lets its agents inherit and the
/// global `[env]`.
fn new_agent_plan(
    provider_config: &crate::config::ProviderCommandConfig,
    allowed: &AgentEnvironment,
    global_env: &std::collections::BTreeMap<String, String>,
    start: crate::model::ConversationStart,
) -> crate::worker::LaunchPlan {
    let recognition = if provider_config.tracks_conversations() {
        crate::conversation::recognise::recognise(
            &provider_config.command,
            provider_config.cli_setting(),
            allowed,
            global_env,
        )
    } else {
        crate::conversation::recognise::Recognition::NotKnown
    };
    crate::engine::create_plan(provider_config, &recognition, start)
}

/// Launch a new standalone agent's first tab.
#[expect(
    clippy::too_many_arguments,
    reason = "every input of the create job, handed over once by the job that planned it"
)]
fn launch_standalone_session(
    session: AgentSession,
    prepared: PreparedStandaloneLaunch,
    status_message: crate::status_text::StatusText,
    config: &Config,
    worker_tx: &Sender<WorkerEvent>,
    term_size: (u16, u16),
    create_key: String,
    identity: crate::term_identity::TerminalIdentity,
    gate: &crate::process_sessions::SpawnGate,
) {
    let folder_label = crate::home_path::shorten_home(Path::new(session.directory()));
    let _ = worker_tx.send(WorkerEvent::CreateAgentProgress {
        status_op_id: create_key.clone(),
        message: crate::status_text![
            "Launching ",
            n(session.provider.as_str()),
            " in ",
            q(folder_label),
            "..."
        ],
    });
    let missing_lead = prepared
        .replaced_missing_provider
        .as_deref()
        .map(|missing| {
            let notice = crate::provider::missing_provider_start_notice(
                crate::provider::MissingProviderStartSubject::Agent(&session.display_label()),
                missing,
                session.provider.as_str(),
            );
            logger::warn(&notice.to_string());
            notice
        });
    let status = CreateStatus::compose(
        status_message,
        missing_lead,
        Vec::new(),
        crate::statusline::QuietSurfaces::LOUD,
    );
    // crossterm::terminal::size() returns (cols, rows).
    let (cols, rows) = term_size;
    let agent_environment =
        AgentEnvironment::new(&config.agent_environment, &prepared.provider_config);
    let request = AgentLaunchRequest {
        // Create is always the session-slot tab. (Evaluated before `session` is moved.)
        tab_id: session.slot_tab_id().to_owned(),
        provider: session.provider.clone(),
        replaced_missing_provider: None,
        // A brand-new standalone agent starts a fresh conversation; the dynamic
        // per-provider resume rule applies to later launches like any agent's.
        resume: false,
        plan: new_agent_plan(
            &prepared.provider_config,
            &agent_environment,
            &config.env,
            crate::model::ConversationStart::Fresh,
        ),
        session,
        agent_environment,
        provider_config: prepared.provider_config,
        env: prepared.env,
        project_env: None,
        identity,
        pty_size: (rows, cols),
        scrollback_lines: config.ui.agent_scrollback_lines,
        kind: AgentLaunchKind::Create {
            status_message: status.message,
            status_warns: status.warns,
            status_notes: status.notes.map(Box::new),
            pull_request_pin: None,
            // There is no repository behind this agent; only the worktree rollback
            // reads this, and `owns_worktree: false` switches it off.
            repo_path: String::new(),
            owns_worktree: false,
            startup_result: None,
            status_op_id: create_key,
            birth_identity: None,
        },
        wants_fullscreen: false,
        // Loud: what dux does and does not do with the folder is the whole
        // point of the sentence and is nowhere on screen.
        status_quiet: status.quiet,
    };
    run_agent_launch_job(request, worker_tx, gate);
}

#[expect(
    clippy::too_many_arguments,
    reason = "every input of the create job, handed over once by the job that planned it"
)]
fn launch_managed_create(
    plan: ManagedCreatePlan,
    claimed_record: Option<crate::storage::WorktreeRecordId>,
    paths: &DuxPaths,
    config: &Config,
    worker_tx: &Sender<WorkerEvent>,
    term_size: (u16, u16),
    create_key: &str,
    identity: crate::term_identity::TerminalIdentity,
    mut creation_notes: Vec<crate::status_text::StatusText>,
    registries: CreateJobRegistries,
) {
    let registry = registries.processes.clone();
    let rollback = Rollback {
        moved_forward: plan.moved_forward.clone(),
        registries,
        create_key: create_key.to_string(),
        grace: crate::config::shutdown_grace(config.shutdown_timeout_seconds),
        wait: std::time::Duration::from_secs(u64::from(config.removal_wait_seconds)),
        worker_tx: worker_tx.clone(),
        db_path: paths.sessions_db_path.clone(),
        record: claimed_record,
    };
    let ManagedCreatePlan {
        project,
        resolved_provider: resolved,
        source_branch,
        status_message,
        status_quiet,
        branch_name,
        worktree_path,
        owns_worktree,
        title,
        launch_with_resume,
        pending_copy,
        status_lead,
        pull_request_pin,
        worktree,
        moved_forward: _,
    } = plan;
    let repo_path = PathBuf::from(&project.path);
    let ownership = if owns_worktree {
        WorktreeOwnership::CreatedByThisJob
    } else {
        WorktreeOwnership::Preexisting
    };
    log_worktree_use(ownership, &worktree_path, &branch_name);
    let launch_with_resume = launch_with_resume && resolved.replaced.is_none();
    let started_providers = if launch_with_resume {
        vec![resolved.provider.as_str().to_string()]
    } else {
        Vec::new()
    };
    let workspace = worktree.workspace(&project, source_branch, branch_name, &worktree_path);
    let session = new_agent_session(resolved.provider, workspace, title, started_providers);
    let provider_cfg = resolved.config;
    let status_lead =
        prepend_missing_provider_lead(resolved.replaced.as_deref(), &session, status_lead);
    let failed = CreateFailure {
        repo_path: &repo_path,
        ownership,
        rollback: &rollback,
        worker_tx,
        create_key,
    };
    if let Err(hint) = check_provider_available(&provider_cfg) {
        logger::error(&format!("provider not found for {}: {hint}", session.id));
        failed.report(&session, hint);
        return;
    }
    // The planned copy runs here, after the provider check and before the startup
    // command, so a missing provider keeps the work and the command sees the files.
    if let Some(copy) = pending_copy
        && !apply_pending_copy(
            copy,
            &session,
            &repo_path,
            ownership,
            worker_tx,
            create_key,
            &mut creation_notes,
            &rollback,
        )
    {
        return;
    }
    let status = CreateStatus::compose(status_message, status_lead, creation_notes, status_quiet);
    ProvisionedCreate {
        project,
        session,
        provider_cfg,
        repo_path,
        owns_worktree,
        launch_with_resume,
        status,
        pull_request_pin,
        rollback,
        registry,
    }
    .launch(paths, config, worker_tx, term_size, create_key, identity);
}

fn prepend_missing_provider_lead(
    replaced: Option<&str>,
    session: &AgentSession,
    status_lead: Option<crate::status_text::StatusText>,
) -> Option<crate::status_text::StatusText> {
    let Some(missing) = replaced else {
        return status_lead;
    };
    let notice = crate::provider::missing_provider_start_notice(
        crate::provider::MissingProviderStartSubject::Agent(&session.display_label()),
        missing,
        session.provider.as_str(),
    );
    logger::warn(&notice.to_string());
    Some(match status_lead {
        Some(prev) => crate::status_text![notice, " ", prev],
        None => notice,
    })
}

fn send_create_launch_progress(
    worker_tx: &Sender<WorkerEvent>,
    create_key: &str,
    provider: &str,
    start: crate::model::ConversationStart,
) {
    let launch_message = if start.is_resume() {
        format!("Continuing {provider} in the existing worktree...")
    } else {
        format!("Launching {provider} in a fresh session...")
    };
    let _ = worker_tx.send(WorkerEvent::CreateAgentProgress {
        status_op_id: create_key.to_string(),
        message: launch_message.into(),
    });
}

/// A managed create whose worktree is ready and whose provider is available,
/// on its way to its launch.
struct ProvisionedCreate {
    /// The project the agent is in.
    project: crate::model::Project,
    /// The agent.
    session: AgentSession,
    /// How its provider runs.
    provider_cfg: crate::config::ProviderCommandConfig,
    /// The project's repository.
    repo_path: PathBuf,
    /// Whether the create made the worktree, and so takes it back.
    owns_worktree: bool,
    /// Whether the launch continues the provider's conversation.
    launch_with_resume: bool,
    /// What the create's final says.
    status: CreateStatus,
    /// The pull request a review copy is pinned to.
    pull_request_pin: Option<Box<crate::worker::PullRequestPin>>,
    /// What takes the worktree back when the launch fails.
    rollback: Rollback,
    /// The process sessions the startup command runs in.
    registry: crate::process_sessions::AgentProcessRegistry,
}

/// A new agent's birth branch as git has it right after the create: the ref dux made
/// (when it made one) and where it points, so a later delete can tell it from another.
fn birth_identity_of(
    session: &AgentSession,
    repo_path: &Path,
) -> Option<crate::branch_history::SeenBranch> {
    let managed = session.workspace.as_managed()?;
    let identity = (managed.branch_provenance == BranchProvenance::CreatedByDux)
        .then(|| {
            crate::branch_history::branch_creation_entry(repo_path, &managed.branch_name)
                .ok()
                .flatten()
        })
        .flatten();
    Some(crate::branch_history::SeenBranch {
        name: managed.branch_name.clone(),
        identity,
        tip: crate::git::resolve_branch_oid(repo_path, &managed.branch_name)
            .ok()
            .flatten(),
    })
}

/// The run of `project`'s startup command a new `session` gets, when the project
/// has one: only a worktree dux made runs it; the person's own was set up by
/// them, and the create's note says the command was not run there.
fn startup_command_run(
    project: &crate::model::Project,
    session: &AgentSession,
    config: &Config,
    env: &[(String, String)],
) -> Option<StartupCommandRun> {
    let command = project
        .startup_command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())?;
    Some(StartupCommandRun {
        project: project.clone(),
        session: session.clone(),
        worktree: session.workspace.as_managed()?.into(),
        command: command.to_string(),
        terminal: config.startup_command_terminal.clone(),
        env: env.to_vec(),
    })
}

/// The environment a launch starts with, and the project's variables it gets
/// only once git confirms its folder, when it is held back.
type LaunchEnv = (
    Vec<(String, String)>,
    Option<Box<crate::worker::ProjectEnvGate>>,
);

/// The environment a create's launch starts with, and for an agent in the
/// person's worktree the project's variables it gets only once git confirms,
/// in the launch's own work, that its folder is the project's worktree.
///
/// # Errors
///
/// Why the global or the project's variables do not resolve.
fn create_launch_env(
    project: &crate::model::Project,
    session: &AgentSession,
    repo_path: &Path,
    config: &Config,
) -> anyhow::Result<LaunchEnv> {
    if session.workspace.persons_worktree().is_none() {
        let with_project = crate::config::resolve_agent_env(&config.env, &project.env)?;
        return Ok((with_project, None));
    }
    let global = crate::config::resolve_agent_env(&config.env, &std::collections::BTreeMap::new())?;
    let gate = crate::worker::ProjectEnvGate {
        check: crate::engine::FolderCheck::new(session, Some(repo_path.to_path_buf())),
        env: crate::engine::project_env_or_refusal(&config.env, project, session),
        project: project.name.clone(),
    };
    Ok((global, Some(Box::new(gate))))
}

impl ProvisionedCreate {
    /// Resolve the agent's environment, run the project's startup command, and launch
    /// the provider, reporting each step to `worker_tx` under `create_key`.
    fn launch(
        self,
        paths: &DuxPaths,
        config: &Config,
        worker_tx: &Sender<WorkerEvent>,
        term_size: (u16, u16),
        create_key: &str,
        identity: crate::term_identity::TerminalIdentity,
    ) {
        let Self {
            project,
            session,
            provider_cfg,
            repo_path,
            owns_worktree,
            launch_with_resume,
            status,
            pull_request_pin,
            rollback,
            registry,
        } = self;
        let failed = CreateFailure {
            repo_path: &repo_path,
            ownership: if owns_worktree {
                WorktreeOwnership::CreatedByThisJob
            } else {
                WorktreeOwnership::Preexisting
            },
            rollback: &rollback,
            worker_tx,
            create_key,
        };
        let (env, gate) = match create_launch_env(&project, &session, &repo_path, config) {
            Ok(env) => env,
            Err(err) => {
                // The worktree exists by now, so a failed create removes it like every other
                // failure past this point; left behind, it would push the next attempt onto a name.
                failed.report(
                    &session,
                    crate::status_text![
                        "Invalid environment variables for project ",
                        q(project.name),
                        format!(": {:#}", err)
                    ],
                );
                return;
            }
        };
        let startup_result = startup_command_run(&project, &session, config, &env).map(|run| {
            Box::new(run_create_startup_command(
                paths, run, &registry, worker_tx, create_key,
            ))
        });
        let start = if launch_with_resume {
            crate::model::ConversationStart::Resume
        } else {
            crate::model::ConversationStart::Fresh
        };
        send_create_launch_progress(worker_tx, create_key, session.provider.as_str(), start);
        // crossterm::terminal::size() returns (cols, rows).
        let (cols, rows) = term_size;
        let birth_identity = birth_identity_of(&session, &repo_path).map(Box::new);
        let agent_environment = AgentEnvironment::new(&config.agent_environment, &provider_cfg);
        let plan = new_agent_plan(&provider_cfg, &agent_environment, &config.env, start);
        let request = AgentLaunchRequest {
            // Create is always the session-slot tab, effective provider ==
            // session.provider. (Evaluated before `session` is moved.)
            tab_id: session.slot_tab_id().to_owned(),
            provider: session.provider.clone(),
            replaced_missing_provider: None,
            session,
            agent_environment,
            provider_config: provider_cfg,
            env,
            project_env: gate,
            identity,
            resume: plan.start.is_resume(),
            plan,
            pty_size: (rows, cols),
            scrollback_lines: config.ui.agent_scrollback_lines,
            kind: AgentLaunchKind::Create {
                status_message: status.message,
                status_warns: status.warns,
                status_notes: status.notes.map(Box::new),
                pull_request_pin,
                repo_path: repo_path.to_string_lossy().to_string(),
                owns_worktree,
                startup_result,
                status_op_id: create_key.to_string(),
                birth_identity,
            },
            // A freshly created agent lands focused-but-minimized;
            // only fullscreen-seeking gestures set this, and create is never one.
            wants_fullscreen: false,
            status_quiet: status.quiet,
        };
        let gate = crate::process_sessions::SpawnGate::new(
            rollback.registries.processes.clone(),
            rollback.registries.worktrees.clone(),
        );
        run_agent_launch_job_with(request, worker_tx, Some(&rollback), &gate);
    }
}

/// Log which worktree, at `worktree_path` on `branch_name`, a create uses, as
/// `ownership` says it came to have it.
fn log_worktree_use(ownership: WorktreeOwnership, worktree_path: &Path, branch_name: &str) {
    match ownership {
        WorktreeOwnership::CreatedByThisJob => logger::info(&format!(
            "created worktree {} on branch {}",
            worktree_path.display(),
            branch_name
        )),
        WorktreeOwnership::Preexisting => logger::info(&format!(
            "reusing worktree {} on branch {} for new provider session",
            worktree_path.display(),
            branch_name
        )),
    }
}

/// A new, active agent running `provider` in `workspace`, titled `title`, with
/// the providers it has `started_providers` already.
fn new_agent_session(
    provider: crate::model::ProviderKind,
    workspace: AgentWorkspace,
    title: Option<String>,
    started_providers: Vec<String>,
) -> AgentSession {
    AgentSession {
        id: Uuid::new_v4().to_string(),
        slot_tab_id: Uuid::new_v4().to_string(),
        provider,
        workspace,
        title,
        started_providers,
        desired_running: true,
        auto_reopen_enabled: true,
        status: SessionStatus::Active,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        last_focused_tab: None,
    }
}

/// The session a create from `project`'s existing worktree will make, before
/// the create has made it: what the engine's resume decision reads, with
/// nothing started in that folder yet.
pub(crate) fn adopted_worktree_session(
    project: &crate::model::Project,
    provider: crate::model::ProviderKind,
    branch_name: &str,
    worktree_path: &Path,
) -> AgentSession {
    new_agent_session(
        provider,
        AgentWorkspace::Managed(ManagedWorkspace {
            project_id: project.id.clone(),
            project_path: Some(project.path.clone()),
            source_branch: branch_name.to_string(),
            initial_branch: branch_name.to_string(),
            branch_provenance: BranchProvenance::Adopted,
            branch_name: branch_name.to_string(),
            worktree_path: worktree_path.to_string_lossy().into_owned(),
        }),
        None,
        Vec::new(),
    )
}

/// The session a create in the person's own worktree at `worktree_path` makes.
#[cfg(test)]
fn persons_worktree_session(
    project: &crate::model::Project,
    provider: crate::model::ProviderKind,
    branch_name: &str,
    worktree_path: &Path,
) -> AgentSession {
    new_agent_session(
        provider,
        AgentWorkspace::External(crate::model::ExternalWorkspace {
            project_id: project.id.clone(),
            project_path: Some(project.path.clone()),
            source_branch: branch_name.to_string(),
            initial_branch: branch_name.to_string(),
            branch_name: branch_name.to_string(),
            worktree_path: worktree_path.to_string_lossy().into_owned(),
        }),
        None,
        Vec::new(),
    )
}

/// How a managed create that fails once its worktree exists reports it: the
/// worktree it made is rolled back first.
struct CreateFailure<'a> {
    /// The project's repository.
    repo_path: &'a Path,
    /// Whether the create made the worktree, and so takes it back.
    ownership: WorktreeOwnership,
    /// What takes the worktree back.
    rollback: &'a Rollback,
    /// Where the failure is reported.
    worker_tx: &'a Sender<WorkerEvent>,
    /// The create's status key.
    create_key: &'a str,
}

impl CreateFailure<'_> {
    /// Roll back the worktree `session` was made in, when the create made it,
    /// and report the create failed with `message`.
    fn report(&self, session: &AgentSession, message: crate::status_text::StatusText) {
        if self.ownership == WorktreeOwnership::CreatedByThisJob
            && let Some(managed) = session.workspace.as_managed()
        {
            rollback_created_worktree(
                self.repo_path,
                managed,
                &session.id,
                session.created_at,
                Some(self.rollback),
            );
        }
        let _ = self.worker_tx.send(WorkerEvent::CreateAgentFailed {
            status_op_id: self.create_key.to_string(),
            attempted_name: Some(session.display_label()),
            message: failed_create_told(session, message),
        });
    }
}

/// `message`, the failure of a create of `session`, followed by what became of
/// the person's worktree when the agent was to work in one: it was left as it was.
fn failed_create_told(
    session: &AgentSession,
    message: crate::status_text::StatusText,
) -> crate::status_text::StatusText {
    match session.workspace.folder_removal_right() {
        crate::model::FolderRemovalRight::ExternalWorktree { path } => {
            persons_worktree_left_told(message, Path::new(path))
        }
        crate::model::FolderRemovalRight::NotAFolder
        | crate::model::FolderRemovalRight::ChosenByUser { .. }
        | crate::model::FolderRemovalRight::CreatedByDux { .. } => message,
    }
}

/// `message`, the failure of a create of an agent in the person's own worktree
/// at `worktree`, followed by the sentence that says the worktree was left as
/// it was. Every failure exit of such a create ends with it.
pub(crate) fn persons_worktree_left_told(
    message: crate::status_text::StatusText,
    worktree: &Path,
) -> crate::status_text::StatusText {
    let ended = message.message().trim_end().ends_with(['.', '!', '?']);
    crate::status_text![
        message,
        if ended { " " } else { ". " },
        "Your worktree ",
        n(crate::home_path::shorten_home(worktree)),
        " was left as it was."
    ]
}

/// What a create's final says, and how loudly.
struct CreateStatus {
    /// The whole sentence: a leading warning, the success line, then the notes.
    message: crate::status_text::StatusText,
    /// Whether it leads with a warning.
    warns: bool,
    /// The lead and the notes on their own, so a create whose startup command
    /// fails can still say them after its failure sentence.
    notes: Option<crate::status_text::StatusText>,
    /// The surfaces it is quiet on.
    quiet: crate::statusline::QuietSurfaces,
}

/// The copy of the project checkout's uncommitted changes into a new agent on the
/// `attached` branch, or else on `leading_branch`, when the create asked for one. An agent
/// started from origin's commit (`origin_start`) has nothing to copy: the checkout had no
/// changes, or a note already says why they stayed.
fn project_copy(
    project: &crate::model::Project,
    source: PathBuf,
    attached: Option<String>,
    leading_branch: &str,
    (uncommitted, origin_start): (UncommittedCopy, Option<&str>),
) -> Option<PendingCopy> {
    (uncommitted == UncommittedCopy::CopyIntoAgent && origin_start.is_none()).then(|| PendingCopy {
        source,
        source_desc: crate::status_text!["project ", q(project.name)],
        on_head_mismatch: HeadMismatch::SkipWithNote {
            branch: attached.unwrap_or_else(|| leading_branch.to_string()),
        },
        check: None,
    })
}

/// `1 commit` or `N commits`.
fn commit_count(count: u32) -> String {
    if count == 1 {
        "1 commit".to_string()
    } else {
        format!("{count} commits")
    }
}

/// The notice for an agent started from origin's latest because the local branch and
/// origin each hold commits the other lacks.
fn diverged_start_notice(
    branch: &str,
    divergence: &git::Divergence,
) -> crate::status_text::StatusText {
    crate::status_text![
        q(branch),
        format!(
            " has {} that origin lacks and origin has {} that ",
            commit_count(divergence.local_only),
            commit_count(divergence.origin_only)
        ),
        q(branch),
        " lacks, so the agent started from origin's latest and ",
        q(branch),
        " was left as it is. To bring the project's checkout in line with origin, open a terminal on the project and merge or rebase it."
    ]
}

/// `"<branch>" has N commits that origin lacks and origin has M commits that "<branch>"
/// lacks`, the counts as words and the branch as a chip.
fn divergence_counts(branch: &str, divergence: &git::Divergence) -> Prose {
    Prose::new()
        .quoted(branch)
        .text(format!(
            " has {} that origin lacks and origin has {} that ",
            commit_count(divergence.local_only),
            commit_count(divergence.origin_only)
        ))
        .quoted(branch)
        .text(" lacks")
}

/// The notice for an agent started from the local branch of a diverged project so the
/// checkout's uncommitted changes could be copied into it.
fn local_start_for_copy_notice(
    branch: &str,
    divergence: &git::Divergence,
) -> crate::status_text::StatusText {
    Prose::new()
        .text("The agent started from the local ")
        .quoted(branch)
        .text(" so that the project checkout's uncommitted changes could be copied into it, and as ")
        .then(divergence_counts(branch, divergence))
        .text(", the agent is behind origin. To bring in origin's commits, open a terminal on the agent and merge or rebase its branch.")
        .into()
}

/// The create dialog's copy box, with how many files the copy would carry when that
/// count is known and above zero.
pub fn copy_uncommitted_label(uncommitted_files: Option<u32>) -> Prose {
    let label = Prose::new().text("Copy uncommitted changes from the project checkout");
    match uncommitted_files {
        None | Some(0) => label,
        Some(1) => label.text(" (1 file)"),
        Some(files) => label.text(format!(" ({files} files)")),
    }
}

/// The create dialog's warning, shown while its copy box is ticked: a create that pulls
/// first, in a project whose `leading_branch` and origin's copy have each moved on and whose
/// checkout has uncommitted changes, starts the agent from the local branch, behind origin.
/// Ask it only for a create that pulls first; one that does not starts from the local
/// branch anyway. Reads what dux last fetched and never asks origin; blocking, so run it on
/// a worker.
pub fn copy_start_warning(repo_path: &Path, leading_branch: &str) -> Option<Prose> {
    let divergence = match git::recorded_divergence(repo_path, leading_branch) {
        Ok(divergence) => divergence?,
        Err(error) => {
            logger::debug(&crate::format_whole!(
                "could not compare {leading_branch} with origin's in {}: {error:#}",
                repo_path.display()
            ));
            return None;
        }
    };
    match git::uncommitted_changes_to_copy(repo_path) {
        Ok(false) => None,
        Ok(true) => Some(
            Prose::new()
                .text("The agent will start from the local ")
                .quoted(leading_branch)
                .text(", behind origin, so that the uncommitted changes in the project checkout can be copied into it: ")
                .then(divergence_counts(leading_branch, &divergence))
                .text(". Untick the box to start it from origin's latest instead."),
        ),
        Err(error) => {
            logger::debug(&crate::format_whole!(
                "could not tell whether {} has uncommitted changes: {error:#}",
                repo_path.display()
            ));
            None
        }
    }
}

impl CreateStatus {
    /// Notes ride the keyed create-op final so they surface as the visible status, and
    /// make even a quiet create speak; a warning leads the success line and keeps it on screen.
    fn compose(
        message: crate::status_text::StatusText,
        lead: Option<crate::status_text::StatusText>,
        notes: Vec<crate::status_text::StatusText>,
        quiet: crate::statusline::QuietSurfaces,
    ) -> Self {
        let join = |joined: crate::status_text::StatusText,
                    part: crate::status_text::StatusText| {
            crate::status_text![joined, " ", part]
        };
        let warns = lead.is_some();
        let trailing_notes = notes.into_iter().reduce(join);
        let status_notes = lead
            .clone()
            .into_iter()
            .chain(trailing_notes.clone())
            .reduce(join);
        let quiet = if status_notes.is_some() {
            crate::statusline::QuietSurfaces::LOUD
        } else {
            quiet
        };
        let message = lead
            .into_iter()
            .chain(std::iter::once(message))
            .chain(trailing_notes)
            .reduce(join)
            .unwrap_or_default();
        Self {
            message,
            warns,
            notes: status_notes,
            quiet,
        }
    }
}

/// Run a create's startup command, `run`, saying so first and logging how it
/// ended.
fn run_create_startup_command(
    paths: &DuxPaths,
    run: StartupCommandRun,
    registry: &crate::process_sessions::AgentProcessRegistry,
    worker_tx: &Sender<WorkerEvent>,
    create_key: &str,
) -> crate::startup::StartupCommandResult {
    let _ = worker_tx.send(WorkerEvent::CreateAgentProgress {
        status_op_id: create_key.to_string(),
        message: crate::status_text![
            "Running startup command for agent ",
            q(run.session.display_label()),
            "..."
        ],
    });
    let result = run_startup_command(paths, run, registry);
    let log = if result.log_kept {
        format!(" (log: {})", result.log_path.display())
    } else {
        String::new()
    };
    match &result.status {
        Ok(()) => logger::info(&format!(
            "startup command succeeded for {}{log}",
            result.session_id
        )),
        Err(err) => logger::error(&format!(
            "startup command failed for {}: {err}{log}",
            result.session_id
        )),
    }
    result
}

/// The shared registries an agent create reports into: the process sessions its
/// startup command runs in, and the per-worktree registry its folder is held in.
#[derive(Clone, Default, Debug)]
pub struct CreateJobRegistries {
    /// The process sessions the startup command runs in.
    pub processes: crate::process_sessions::AgentProcessRegistry,
    /// The per-worktree registry the folder is held in.
    pub worktrees: crate::worktree_ops::WorktreeOps,
    /// What the pull before the create asks before git moves the project's
    /// checkout (see [`crate::checkout_move`]).
    pub moves: crate::checkout_move::CheckoutMoveGuard,
}

/// Creates an agent on the calling worker thread: provisions its worktree (or takes
/// its folder), runs the startup command and launches the provider, reporting to `worker_tx`.
#[expect(
    clippy::too_many_arguments,
    reason = "every input of the create job, handed over once by the worker that starts it"
)]
pub fn run_create_agent_job(
    request: CreateAgentRequest,
    paths: DuxPaths,
    config: &Config,
    worker_tx: &Sender<WorkerEvent>,
    term_size: (u16, u16),
    status_op_id: String,
    identity: crate::term_identity::TerminalIdentity,
    registries: CreateJobRegistries,
    resume_start: crate::model::ConversationStart,
) {
    let CreateJobRegistries {
        processes: registry,
        worktrees,
        moves,
    } = registries;
    // The opaque create-agent op id keys every progress and failure event and rides
    // in `AgentLaunchKind::Create`, so the launch handler resolves the final on the same id.
    let create_key = status_op_id;
    // Non-fatal notes accumulated across the job, appended to the create status so
    // they ride the keyed final and stay visible.
    let mut creation_notes: Vec<crate::status_text::StatusText> = Vec::new();
    // Standalone agents bypass worktree provisioning and its disk rollbacks.
    if let CreateAgentRequest::Standalone {
        folder,
        title,
        provider,
        working_copies,
    } = request
    {
        let gate = crate::process_sessions::SpawnGate::new(registry.clone(), worktrees.clone());
        run_create_standalone_agent_job(
            &folder,
            &title,
            &provider,
            &working_copies,
            paths,
            config,
            worker_tx,
            term_size,
            create_key,
            identity,
            &gate,
        );
        return;
    }
    if let CreateAgentRequest::StandaloneInNewFolder {
        root,
        title,
        provider,
    } = request
    {
        let gate = crate::process_sessions::SpawnGate::new(registry.clone(), worktrees.clone());
        run_create_standalone_agent_in_new_folder_job(
            &root, &title, &provider, config, worker_tx, term_size, create_key, identity, &gate,
            &worktrees,
        );
        return;
    }
    let plan = {
        let mut context = CreatePlanContext {
            paths: &paths,
            config,
            worker_tx,
            create_key: &create_key,
            creation_notes: &mut creation_notes,
            worktrees: &worktrees,
            moves: &moves,
            network_timeout: config.git.network_timeout(),
            attempted_name: None,
            resume_start,
            claimed_record: std::cell::Cell::new(None),
        };
        let Some(plan) = context.plan(request) else {
            return;
        };
        (plan, context.claimed_record.get())
    };
    let (plan, claimed_record) = plan;
    launch_managed_create(
        plan,
        claimed_record,
        &paths,
        config,
        worker_tx,
        term_size,
        &create_key,
        identity,
        creation_notes,
        CreateJobRegistries {
            processes: registry,
            worktrees,
            moves,
        },
    );
}
/// Launches an agent tab's provider in a PTY on the calling worker thread, through `gate`,
/// reporting the outcome to `worker_tx`.
pub fn run_agent_launch_job(
    request: AgentLaunchRequest,
    worker_tx: &Sender<WorkerEvent>,
    gate: &crate::process_sessions::SpawnGate,
) {
    run_agent_launch_job_with(request, worker_tx, None, gate);
}

/// Take back the worktree a create's launch `request` made, now that the
/// launch failed: only a create's, and only one the create made; answers the
/// failure's `message`, saying what became of the person's worktree.
fn roll_back_failed_create(
    request: &AgentLaunchRequest,
    rollback: Option<&Rollback>,
    message: crate::status_text::StatusText,
) -> crate::status_text::StatusText {
    // A create's folder that dux created was created by this very create, so
    // the failed launch takes it back, and only while nothing is in it.
    if let AgentLaunchKind::Create { .. } = &request.kind
        && let crate::model::FolderRemovalRight::CreatedByDux { path, identity } =
            request.session.workspace.folder_removal_right()
    {
        crate::agent_folders::remove_if_unused(Path::new(path), identity);
    }
    if let AgentLaunchKind::Create {
        repo_path,
        owns_worktree,
        ..
    } = &request.kind
        && *owns_worktree
        && let Some(managed) = request.session.workspace.as_managed()
    {
        rollback_created_worktree(
            Path::new(repo_path),
            managed,
            &request.session.id,
            request.session.created_at,
            rollback,
        );
    }
    match request.kind {
        AgentLaunchKind::Create { .. } => failed_create_told(&request.session, message),
        _ => message,
    }
}

/// The CLI's own setup for a launch, on its worker: its arguments, and variables after every
/// other. `Err` carries why it must not start: the conversation it reopens does not exist.
fn ready_launch(
    request: &mut AgentLaunchRequest,
    launch_env: &mut Vec<(String, String)>,
    worker_tx: &Sender<WorkerEvent>,
) -> Result<Vec<String>, crate::status_text::StatusText> {
    let tracked = request.plan.reads_reports();
    let preparation = crate::conversation::prepare_launch(request, launch_env);
    if tracked && !request.plan.reads_reports() {
        // Run untracked after all: none of the tracked launch's variables.
        *launch_env = launch_variables(&request.env, &request.plan.env);
    }
    if let Some(warning) = preparation.warning {
        let _ = worker_tx.send(WorkerEvent::PollerStatus(
            crate::engine::StatusUpdate::warning(warning)
                .with_key(format!("launch-setup:{}", request.tab_id)),
        ));
    }
    if let Some((name, sentence)) = preparation.said_once {
        let _ = worker_tx.send(WorkerEvent::SayOnce { name, sentence });
    }
    if let Some((name, sentence)) = preparation.warned_this_run {
        let _ = worker_tx.send(WorkerEvent::WarnThisRun { name, sentence });
    }
    if let Some(wording) = preparation.missing {
        logger::info(&format!(
            "tab {} of {} did not start: its conversation does not exist",
            request.tab_id, request.session.id
        ));
        request.plan.conversation_missing = Some(wording);
        let ending = crate::tab_verdict::TabRunEnding::ConversationMissing { wording };
        return Err(crate::tab_verdict::ending_sentence(&ending, 0).into());
    }
    launch_env.extend(preparation.env);
    Ok(preparation.args)
}

/// The person's `[env]` and dux's own variables for a launch; dux's win, so the
/// person's cannot take the launch's report secret.
fn launch_variables(
    persons: &[(String, String)],
    duxs: &[(String, String)],
) -> Vec<(String, String)> {
    let mut variables: Vec<(String, String)> = persons
        .iter()
        .filter(|(name, _)| !duxs.iter().any(|(own, _)| own == name))
        .cloned()
        .collect();
    variables.extend(duxs.iter().cloned());
    variables
}

/// The refusal when the folder `request` starts in does not answer, or is gone when an
/// agent comes back to it, which the engine is told too. Blocking.
fn folder_to_start_in(
    request: &AgentLaunchRequest,
    worker_tx: &Sender<WorkerEvent>,
) -> Result<(), crate::status_text::StatusText> {
    let session = &request.session;
    let comes_back = request.kind.comes_back();
    match crate::folder_wait::place_now_and_when(Path::new(session.directory())) {
        Some((place, looked)) if place.is_gone() && comes_back => {
            let _ = worker_tx.send(WorkerEvent::FolderRepoStatusReady {
                session_id: session.id.clone(),
                status: git::FolderRepoStatus::Missing,
                looked,
                probe: None,
            });
            Err(crate::engine::reconnect_directory_missing_message(session))
        }
        Some(_) => Ok(()),
        None => Err(crate::prose::Prose::new()
            .text("The folder ")
            .name(crate::home_path::shorten_home(Path::new(
                session.directory(),
            )))
            .text(" of agent ")
            .name(session.display_label())
            .text(
                " did not answer, so dux did not start the agent. Check that the drive or \
                 network share it is on is connected, then start it again.",
            )
            .into()),
    }
}

/// Leave out of `request`'s launch the variables of dux's own environment its CLI
/// never gets, whether or not dux keeps its conversations.
fn withhold_cli_variables(request: &mut AgentLaunchRequest) {
    let config = &request.provider_config;
    let cli = request.plan.cli.or_else(|| {
        crate::conversation::recognise::named_cli(&config.command, config.cli_setting())
    });
    let withheld = cli.map_or(&[][..], crate::known_cli::KnownCli::withheld_variables);
    for name in withheld {
        if !request
            .identity
            .remove
            .iter()
            .any(|removed| removed == name)
        {
            request.identity.remove.push((*name).to_string());
        }
    }
}

/// The variables a launch runs with, once [`open_project_env_gate`] has
/// decided whether its project's are among them, and why they are not when
/// they were held back.
///
/// # Errors
///
/// The refusal naming the project's variable that cannot be resolved, once git
/// has confirmed the folder.
fn gated_launch_variables(
    request: &mut AgentLaunchRequest,
) -> Result<crate::engine::HeldBackEnv, crate::status_text::StatusText> {
    let held_back = open_project_env_gate(request)?;
    Ok((launch_variables(&request.env, &request.plan.env), held_back))
}

/// Give the launch the project's variables once git confirms, here in the
/// launch's own work, that the agent's folder is the project's worktree;
/// otherwise it keeps the global variables alone, and this answers why.
///
/// # Errors
///
/// The refusal naming the project's variable that cannot be resolved, once git
/// has confirmed the folder: the agent never starts without them.
fn open_project_env_gate(
    request: &mut AgentLaunchRequest,
) -> Result<Option<crate::prose::Prose>, crate::status_text::StatusText> {
    let Some(gate) = request.project_env.take() else {
        return Ok(None);
    };
    match gate
        .check
        .confirm(crate::engine::adding_project_variables(&gate.project))
    {
        Ok(()) => {
            request.env = gate.env?;
            Ok(None)
        }
        Err(refused) => Ok(Some(refused.into_prose())),
    }
}

/// [`run_agent_launch_job`], with what a create's launch needs to take its
/// worktree back if the launch fails.
fn run_agent_launch_job_with(
    mut request: AgentLaunchRequest,
    worker_tx: &Sender<WorkerEvent>,
    rollback: Option<&Rollback>,
    gate: &crate::process_sessions::SpawnGate,
) {
    withhold_cli_variables(&mut request);

    // Every failure ends the same way: take back what the create made, then
    // tell the engine the launch failed.
    let fail = |request: AgentLaunchRequest, message: crate::status_text::StatusText| {
        let message = roll_back_failed_create(&request, rollback, message);
        let _ = worker_tx.send(WorkerEvent::AgentLaunchFailed(Box::new(
            AgentLaunchFailedData { request, message },
        )));
    };

    let (mut launch_env, held_back) = match gated_launch_variables(&mut request) {
        Ok(gated) => gated,
        Err(message) => {
            fail(request, message);
            return;
        }
    };

    if let Err(message) = check_provider_available(&request.provider_config) {
        logger::error(&format!(
            "provider availability check failed for {}: {message}",
            request.session.id
        ));
        fail(request, message);
        return;
    }

    if let Err(message) = folder_to_start_in(&request, worker_tx) {
        fail(request, message);
        return;
    }

    let launch_args = match ready_launch(&mut request, &mut launch_env, worker_tx) {
        Ok(args) => args,
        Err(message) => {
            fail(request, message);
            return;
        }
    };
    let (rows, cols) = request.pty_size;
    logger::debug(&format!(
        "spawning PTY {:?} {:?} in {} ({}x{}, resume_supported={})",
        request.provider_config.command,
        launch_args,
        request.session.directory(),
        cols,
        rows,
        request.provider_config.supports_session_resume()
    ));

    // Announced before the last check and kept until the engine registers the session:
    // a removal claiming the folder either refuses this spawn or waits to see its session.
    let spawn_ticket = match gate.enter(Path::new(request.session.directory())) {
        Ok(ticket) => ticket,
        Err(refused) => {
            let message = refused.sentence("start this agent there");
            fail(request, message);
            return;
        }
    };
    let client = match crate::pty::PtyClient::spawn_with_env_opts(
        &request.provider_config.command,
        &launch_args,
        Path::new(request.session.directory()),
        rows,
        cols,
        request.scrollback_lines,
        crate::pty::PtySpawnOptions {
            env: &launch_env,
            track_agent_signals: true,
            conversation_reports_of: request.plan.reports_of(),
            answers_status_question: launch_listens(&request.provider_config),
            identity: &request.identity,
            agent_environment: Some(&request.agent_environment),
        },
    ) {
        Ok(client) => {
            log_held_back_variables(&request, &client);
            client
        }
        Err(err) => {
            // Nothing started, so nothing is left to register; the rollback
            // below is a removal of this very folder and must not wait for it.
            drop(spawn_ticket);
            logger::error(&format!(
                "PTY spawn failed for {}: {err}",
                request.session.id
            ));
            let message = if matches!(request.kind, AgentLaunchKind::Create { .. }) {
                crate::status_text![
                    format!("Failed to start {}: ", request.provider_config.command),
                    crate::status_text::StatusText::from_error(&err)
                ]
            } else {
                crate::status_text::StatusText::from_error(&err)
            };
            fail(request, message);
            return;
        }
    };
    logger::info(&format!("PTY session started for {}", request.session.id));
    let _ = worker_tx.send(WorkerEvent::AgentLaunchReady(Box::new(
        AgentLaunchReadyData {
            request,
            client,
            spawn_ticket: Some(spawn_ticket),
            held_back,
        },
    )));
}

/// Write to dux.log, by name, the inherited variables `client`, the launch of
/// `request`, started without.
fn log_held_back_variables(request: &AgentLaunchRequest, client: &crate::pty::PtyClient) {
    let held = client.held_back_variables();
    if !held.is_empty() {
        logger::info(&format!(
            "tab {} of {} started without {} inherited variables, by name: {}",
            request.tab_id,
            request.session.id,
            held.len(),
            held.join(", ")
        ));
    }
}

/// The status for a pull before a create that dux's own guard refused, worded for what
/// stood in the way; the details are in `dux.log`.
fn refused_pull_note(
    blocker: crate::destructive::Blocker,
    leading_branch: &str,
    repo_path: &Path,
) -> crate::status_text::StatusText {
    use crate::destructive::Blocker;
    let checkout = crate::home_path::shorten_home(repo_path);
    match blocker {
        Blocker::Occupied => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because a running agent, terminal or other program works in a path in ",
            n(checkout),
            " that the update would remove or replace, so the agent starts from the local branch as it is. Stop what runs there, then pull the project yourself; the path in the way is in dux.log."
        ],
        Blocker::Nested => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because a nested worktree or another project's repository stands in a path in ",
            n(checkout),
            " that the update would remove or replace, so the agent starts from the local branch as it is. Delete that agent or remove that project from dux, or move the folder out of the checkout, then pull the project yourself; the path in the way is in dux.log."
        ],
        Blocker::Claimed => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because another dux operation is working in a path in ",
            n(checkout),
            " that the update would remove or replace, so the agent starts from the local branch as it is. Wait for that operation to finish, then pull the project yourself; the path in the way is in dux.log."
        ],
        Blocker::Starting => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because dux was still starting something in ",
            n(checkout),
            " that the update would remove or replace, so the agent was created from the local branch as it is. Pull the project yourself in a moment; the details are in dux.log."
        ],
        Blocker::Standalone => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because a standalone agent's folder stands in a path in ",
            n(checkout),
            " that the update would remove or replace, so the agent starts from the local branch as it is. Delete that agent or move its folder out of the checkout, then pull the project yourself; the path in the way is in dux.log."
        ],
        Blocker::Unreadable => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because it could not tell what is in a path in ",
            n(checkout),
            " that the update would remove or replace, so the agent starts from the local branch as it is. Pull the project yourself once that is settled; the details are in dux.log."
        ],
        Blocker::PersonsWorktree => crate::status_text![
            "Warning: dux did not pull ",
            q(leading_branch),
            " from origin, because a worktree you made stands in a path in ",
            n(checkout),
            " that the update would remove or replace, so the agent starts from the local branch as it is. Move that worktree out of the checkout with ",
            n("git worktree move"),
            ", or remove it with ",
            n("git worktree remove"),
            ", then pull the project yourself; the path in the way is in dux.log."
        ],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::mpsc;

    use super::*;
    use crate::model::{Project, ProjectBranchStatus, ProviderKind};

    /// dux.log's line for a create's startup run names a log only when the
    /// run kept one: here git refuses the folder, so nothing ran and no log
    /// was written.
    #[test]
    fn a_create_startup_run_that_kept_no_log_names_none_in_dux_log() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("not-a-worktree");
        std::fs::create_dir_all(&folder).unwrap();
        let paths = DuxPaths {
            root: root.path().join("dux"),
            config_path: root.path().join("dux/config.toml"),
            sessions_db_path: root.path().join("dux/sessions.sqlite3"),
            worktrees_root: root.path().join("dux/worktrees"),
            lock_path: root.path().join("dux/dux.lock"),
            socket_path: root.path().join("dux/dux.sock"),
        };
        let mut session = crate::engine::test_support::sample_session("s1", "p1", "feature");
        if let crate::model::AgentWorkspace::Managed(copy) = &mut session.workspace {
            copy.worktree_path = folder.to_string_lossy().into_owned();
        }
        let run = StartupCommandRun {
            project: crate::engine::test_support::sample_project(
                "p1",
                root.path().to_string_lossy().as_ref(),
            ),
            worktree: session
                .workspace
                .project_worktree()
                .expect("a managed agent")
                .into(),
            session,
            command: "true".to_string(),
            terminal: crate::config::StartupCommandTerminalConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string()],
            },
            env: Vec::new(),
        };
        let (tx, _rx) = mpsc::channel();

        let (result, logged) = crate::logger::capture_for_test(|| {
            run_create_startup_command(
                &paths,
                run,
                &crate::process_sessions::AgentProcessRegistry::default(),
                &tx,
                "create-1",
            )
        });

        assert!(!result.log_kept, "{:?}", result.status);
        let line = logged
            .iter()
            .find(|line| line.contains("startup command"))
            .unwrap_or_else(|| panic!("{logged:?}"));
        assert!(!line.contains("log:"), "{line}");
    }

    #[test]
    fn the_launch_sees_duxs_report_secret_over_one_the_person_set() {
        let token = crate::conversation::report::TOKEN_VARIABLE;
        let persons = vec![
            (token.to_string(), "the person's".to_string()),
            ("MINE".to_string(), "kept".to_string()),
        ];
        let duxs = vec![(token.to_string(), "dux's".to_string())];
        let folder = tempfile::tempdir().expect("folder");
        let seen = crate::pty::launch_environment(
            folder.path(),
            &launch_variables(&persons, &duxs),
            &crate::term_identity::TerminalIdentity::default(),
            None,
        );
        let value = |name: &str| {
            seen.iter()
                .find(|(set, _)| set == name)
                .map(|(_, value)| value.to_string_lossy().into_owned())
        };
        assert_eq!(value(token).as_deref(), Some("dux's"));
        assert_eq!(value("MINE").as_deref(), Some("kept"));
    }

    /// Creating an agent from a pull request whose branch git cannot compare:
    /// the review copy warning carries git's words tidied and cut.
    #[test]
    fn a_pull_request_branch_git_cannot_compare_is_told_tidied_and_cut() {
        let repo = crate::git::failure_status_tests::repo_needing_extension(
            &"y".repeat(crate::command_output::STATUS_OUTPUT_CHARS * 2),
        );

        let verdict = head_branch_verdict(
            repo.path(),
            "feature",
            7,
            Some("0123456789abcdef0123456789abcdef01234567"),
            None,
            None,
            &HeadContainment::Lacks,
        );

        let HeadBranchVerdict::Copy(reason @ FreshCopyReason::Unknown(_)) = verdict else {
            panic!("git could not compare, so a copy is asked for");
        };
        crate::git::failure_status_tests::assert_tidy(taken_clause(&reason).message());
    }

    /// A create that fails takes its worktree back through the same removal,
    /// which refuses a worktree with another filesystem mounted inside it and
    /// says what to do, rather than letting git delete into the mount.
    #[test]
    fn a_failed_create_keeps_a_worktree_with_a_mount_inside_it() {
        let dir = init_test_repo();
        let repo = dir.path().to_path_buf();
        let worktree = repo.join("wt-mounted");
        let out = crate::git::test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "worktree",
                "add",
                "-b",
                "mounted",
            ])
            .arg(&worktree)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::create_dir_all(worktree.join("deep/mnt")).unwrap();
        std::fs::write(worktree.join("deep/mnt/theirs.txt"), "keep").unwrap();
        let mut session = crate::engine::test_support::sample_session("s-1", "p1", "mounted");
        let managed = match &mut session.workspace {
            crate::model::AgentWorkspace::Managed(managed) => {
                managed.worktree_path = worktree.to_string_lossy().into_owned();
                managed.clone()
            }
            crate::model::AgentWorkspace::Folder(_) | crate::model::AgentWorkspace::External(_) => {
                panic!("a managed agent")
            }
        };
        let (tx, rx) = mpsc::channel();
        let db_path = repo.join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db_path).expect("session store"));
        let (claimed, record) = record_rolled_back_worktree(&db_path, &managed.worktree_path);
        let rollback = Rollback {
            moved_forward: None,
            registries: CreateJobRegistries {
                processes: crate::process_sessions::AgentProcessRegistry::default(),
                worktrees: crate::worktree_ops::WorktreeOps::default(),
                moves: crate::checkout_move::CheckoutMoveGuard::default(),
            },
            create_key: "create-1".to_string(),
            grace: std::time::Duration::ZERO,
            wait: std::time::Duration::from_secs(1),
            worker_tx: tx,
            db_path,
            record: Some(claimed),
        };
        let mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);
        rollback_created_worktree(&repo, &managed, "s-1", session.created_at, Some(&rollback));
        drop(mounted);
        assert_eq!(record(), ("present".to_string(), None));

        let event = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the kept worktree is reported");
        let WorkerEvent::PollerStatus(status) = event else {
            panic!("expected PollerStatus, got {event:?}");
        };
        let text = status.message.clone();
        assert!(text.contains("its new worktree was kept"), "{text}");
        assert!(
            text.contains("another filesystem is mounted inside it"),
            "{text}"
        );
        assert!(text.contains("Unmount it and try again"), "{text}");
        assert!(worktree.join("deep/mnt/theirs.txt").exists(), "{text}");
    }

    /// The flag is named on the command line; a dialog names its box and the
    /// button to press again, which differs between a clone and an add.
    #[test]
    fn a_review_copy_refusal_says_how_to_agree_where_the_user_is() {
        use crate::clone_project::CloneMode;
        use AgreementChannel::{CommandLineFlag, DialogBox};
        let flag = " To go ahead anyway, run the command again with --review-copy.";
        assert_eq!(review_copy_how(CommandLineFlag), flag);
        assert_eq!(
            review_copy_how(DialogBox),
            " To go ahead anyway, tick Create a review copy and create the agent again."
        );
        assert_eq!(
            review_copy_how_before(CommandLineFlag, CloneMode::Clone),
            flag
        );
        assert_eq!(
            review_copy_how_before(CommandLineFlag, CloneMode::AddExisting),
            flag
        );
        assert_eq!(
            review_copy_how_before(DialogBox, CloneMode::Clone),
            " To go ahead anyway, tick Create a review copy and press Clone and create again."
        );
        assert!(
            review_copy_how_before(DialogBox, CloneMode::AddExisting)
                .contains("Add this folder as a project again")
        );
    }

    /// Records a worktree at `path`, as its create's claim does, and answers its
    /// record with a read of its state and why it last changed.
    fn record_rolled_back_worktree(
        db_path: &Path,
        path: &str,
    ) -> (
        crate::storage::WorktreeRecordId,
        impl Fn() -> (String, Option<String>) + use<>,
    ) {
        let store = crate::storage::SessionStore::open_live(db_path).unwrap();
        let id = store
            .record_worktree(
                &crate::storage::NewWorktreeRecord {
                    project: crate::storage::RecordProject {
                        id: "p1",
                        name: None,
                        path: None,
                    },
                    path,
                    path_in_root: None,
                    branch: None,
                    branch_origin: None,
                },
                crate::storage::WorktreeOrigin::Created,
                crate::storage::WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        (id, move || store.worktree_record_state_for_tests(id))
    }

    /// A create that fails takes back the worktree it made, and its record
    /// says it was removed by that rollback.
    #[test]
    fn a_failed_create_records_its_worktree_removed() {
        let dir = init_test_repo();
        let repo = dir.path().to_path_buf();
        let worktree = repo.join("wt-taken-back");
        let out = crate::git::test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "worktree",
                "add",
                "-b",
                "taken-back",
            ])
            .arg(&worktree)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let mut session = crate::engine::test_support::sample_session("s-1", "p1", "taken-back");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            worktree.to_string_lossy().into_owned();
        let managed = session.workspace.as_managed().unwrap().clone();
        let (tx, _rx) = mpsc::channel();
        let db_path = repo.join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db_path).expect("session store"));
        let (claimed, record) = record_rolled_back_worktree(&db_path, &managed.worktree_path);
        let rollback = Rollback {
            moved_forward: None,
            registries: CreateJobRegistries::default(),
            create_key: "create-1".to_string(),
            grace: std::time::Duration::ZERO,
            wait: std::time::Duration::from_secs(1),
            worker_tx: tx,
            db_path,
            record: Some(claimed),
        };

        rollback_created_worktree(&repo, &managed, "s-1", session.created_at, Some(&rollback));

        assert!(!worktree.exists());
        assert_eq!(
            record(),
            ("removed".to_string(), Some("create_rollback".to_string()))
        );
    }

    /// A create that fails after the folder of the worktree it made is gone, deleted and pruned,
    /// still deletes the branch it made for the agent, and says so in whole sentences.
    #[test]
    fn a_failed_create_whose_worktree_folder_is_gone_deletes_the_branch_it_made() {
        let dir = init_test_repo();
        let repo = dir.path().to_path_buf();
        let worktree = repo.join("wt-gone");
        let out = crate::git::test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "worktree",
                "add",
                "-b",
                "minted",
            ])
            .arg(&worktree)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let mut session = crate::engine::test_support::sample_session("s-1", "p1", "minted");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            worktree.to_string_lossy().into_owned();
        let managed = session.workspace.as_managed().unwrap().clone();
        std::fs::remove_dir_all(&worktree).unwrap();
        let out = crate::git::test_support::git_command()
            .args(["-C", repo.to_string_lossy().as_ref(), "worktree", "prune"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let (tx, rx) = mpsc::channel();
        let db_path = repo.join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db_path).expect("session store"));
        let rollback = Rollback {
            moved_forward: None,
            registries: CreateJobRegistries::default(),
            create_key: "create-1".to_string(),
            grace: std::time::Duration::ZERO,
            wait: std::time::Duration::from_secs(1),
            worker_tx: tx,
            db_path,
            record: None,
        };

        rollback_created_worktree(&repo, &managed, "s-1", session.created_at, Some(&rollback));

        let said = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map(|event| match event {
                WorkerEvent::PollerStatus(status) => status.message.clone(),
                other => panic!("expected PollerStatus, got {other:?}"),
            })
            .expect("the rollback says what it found");
        assert!(
            crate::git::branch_exists(&repo, "minted").is_none(),
            "{said}"
        );
        assert!(said.starts_with("The agent was not created. "), "{said}");
        assert!(!said.contains(": The"), "{said}");
    }

    /// Initialize a throwaway git repo with a single commit on `main`.
    fn init_test_repo() -> crate::test_scratch::ScratchDir {
        let dir = crate::test_scratch::ScratchDir::new();
        let p = dir.path();
        let run = |args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .args(args)
                .current_dir(p)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "test"]);
        run(&["config", "user.email", "t@t"]);
        run(&["commit", "--allow-empty", "-m", "init"]);
        dir
    }

    fn test_project(repo: &Path) -> Project {
        Project {
            id: "proj-1".to_string(),
            name: "repo".to_string(),
            path: repo.to_string_lossy().to_string(),
            explicit_default_provider: None,
            // Configured in `drive_create_job_run_with` to run `cat`, a
            // harmless PTY process that stays alive on stdin.
            default_provider: ProviderKind::new("cat"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        }
    }

    /// Everything a create job emitted, for asserting on success, failure,
    /// the final status message, and the progress trail alike.
    struct JobRun {
        session: Option<AgentSession>,
        /// Whether the launch starts its provider in resume mode.
        resume: bool,
        /// The environment the launch hands its provider.
        env: Vec<(String, String)>,
        status_message: Option<String>,
        status_quiet: crate::statusline::QuietSurfaces,
        /// Whether the create's final is a warning rather than an info.
        status_warns: bool,
        failure: Option<String>,
        /// The agent name the failure says it was making, when it had one.
        failure_name: Option<String>,
        /// The question the failure puts to the user, when it is one.
        failure_ask: Option<crate::status_text::StatusAsk>,
        progress: Vec<String>,
        /// Keeps the temporary worktrees root alive so tests can inspect the
        /// created worktree's contents.
        _paths_root: tempfile::TempDir,
    }

    /// A request to adopt a worktree dux made in its folder for `repo`'s project, on a new
    /// branch `name`, made and recorded under `paths`.
    fn adopt_duxs_worktree_named(
        repo: &Path,
        paths: &DuxPaths,
        name: &str,
        custom_name: Option<&str>,
    ) -> CreateAgentRequest {
        let project = test_project(repo);
        let worktree = crate::test_git::add_dux_worktree(
            repo,
            name,
            &paths.worktrees_root.join(&project.name).join(name),
            &paths.sessions_db_path,
            &project.id,
        );
        CreateAgentRequest::ExistingManagedWorktree {
            project,
            worktree_path: worktree,
            branch_name: name.to_string(),
            custom_name: custom_name.map(str::to_string),
        }
    }

    /// [`adopt_duxs_worktree_named`] on branch `adopted`.
    fn adopt_duxs_worktree(
        repo: &Path,
        paths: &DuxPaths,
        custom_name: Option<&str>,
    ) -> CreateAgentRequest {
        adopt_duxs_worktree_named(repo, paths, "adopted", custom_name)
    }

    /// Drive `run_create_agent_job` for an arbitrary request against `repo`
    /// and collect every event the job emitted.
    fn drive_create_job_run(repo: &Path, request: CreateAgentRequest) -> JobRun {
        drive_create_job_run_with_setup(repo, request, |_| {})
    }

    /// Same, with a hook that runs against the job's `DuxPaths` before it starts, so a
    /// test can sabotage the worktree destination and force a deterministic failure.
    fn drive_create_job_run_with_setup(
        repo: &Path,
        request: CreateAgentRequest,
        setup: impl FnOnce(&DuxPaths),
    ) -> JobRun {
        drive_create_job_run_with(repo, request, setup, CreateJobRegistries::default())
    }

    /// Same, with the registries the engine would hand the job.
    fn drive_create_job_run_with(
        repo: &Path,
        request: CreateAgentRequest,
        setup: impl FnOnce(&DuxPaths),
        registries: CreateJobRegistries,
    ) -> JobRun {
        drive_create_job_run_built(
            repo,
            |paths| {
                setup(paths);
                request
            },
            registries,
        )
    }

    /// Same, with the request built against the job's `DuxPaths`, for a test
    /// whose request names a folder inside dux's own.
    fn drive_create_job_run_built(
        repo: &Path,
        build: impl FnOnce(&DuxPaths) -> CreateAgentRequest,
        registries: CreateJobRegistries,
    ) -> JobRun {
        let paths_root = tempfile::tempdir().unwrap();
        let paths = DuxPaths {
            root: paths_root.path().to_path_buf(),
            config_path: paths_root.path().join("config.toml"),
            sessions_db_path: paths_root.path().join("sessions.sqlite3"),
            worktrees_root: paths_root.path().join("worktrees"),
            lock_path: paths_root.path().join("dux.lock"),
            socket_path: paths_root.path().join("dux.sock"),
        };
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        // The database as start-up leaves it, before any job runs.
        crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let request = build(&paths);

        let _ = repo; // repo is referenced by the request; kept alive by caller.
        let mut config = Config::default();
        config.providers.commands.insert(
            "cat".to_string(),
            crate::config::ProviderCommandConfig {
                command: "cat".to_string(),
                ..Default::default()
            },
        );
        config.providers.commands.insert(
            "definitely-not-a-real-command-dux".to_string(),
            crate::config::ProviderCommandConfig {
                command: "definitely-not-a-real-command-dux".to_string(),
                ..Default::default()
            },
        );
        let (tx, rx) = mpsc::channel();
        // What the engine's one resume decision answers for the request: an
        // adopted worktree must continue the conversation left in its folder.
        let resume_start = match &request {
            CreateAgentRequest::ExistingManagedWorktree { .. } => {
                crate::model::ConversationStart::Resume
            }
            _ => crate::model::ConversationStart::Fresh,
        };
        run_create_agent_job(
            request,
            paths,
            &config,
            &tx,
            (80, 24),
            "op-1".to_string(),
            crate::term_identity::TerminalIdentity::default(),
            registries,
            resume_start,
        );
        let mut run = JobRun {
            session: None,
            resume: false,
            env: Vec::new(),
            status_message: None,
            status_quiet: crate::statusline::QuietSurfaces::LOUD,
            status_warns: false,
            failure: None,
            failure_name: None,
            failure_ask: None,
            progress: Vec::new(),
            _paths_root: paths_root,
        };
        while let Ok(event) = rx.try_recv() {
            match event {
                WorkerEvent::AgentLaunchReady(data) => {
                    run.session = Some(data.request.session.clone());
                    run.resume = data.request.resume;
                    run.env.clone_from(&data.request.env);
                    if let AgentLaunchKind::Create {
                        status_message,
                        status_warns,
                        ..
                    } = &data.request.kind
                    {
                        run.status_message = Some(status_message.to_string());
                        run.status_quiet = data.request.status_quiet;
                        run.status_warns = *status_warns;
                    }
                }
                WorkerEvent::CreateAgentFailed {
                    message,
                    attempted_name,
                    ..
                } => {
                    run.failure_ask = message.ask().cloned();
                    run.failure = Some(message.to_string());
                    run.failure_name = attempted_name;
                }
                WorkerEvent::CreateAgentProgress { message, .. } => {
                    run.progress.push(message.to_string());
                }
                _ => {}
            }
        }
        run
    }

    /// Drive `run_create_agent_job` and return the `AgentSession` it constructed;
    /// panics with the failure message when the job emits `CreateAgentFailed`.
    fn drive_create_job(repo: &Path, request: CreateAgentRequest) -> AgentSession {
        let run = drive_create_job_run(repo, request);
        if let Some(message) = run.failure {
            panic!("create job failed: {message}");
        }
        run.session
            .expect("the job should emit an AgentLaunchReady with the session")
    }

    /// A second name that flattens to a folder already there is refused with the
    /// occupied-folder sentence before any branch is made, and the folder is left as it was.
    #[test]
    fn a_name_whose_folder_is_already_there_is_refused_before_anything_is_made() {
        let repo = init_test_repo();
        let clash = "dependabot-cargo/tray-icon-0.26.1";
        let run = drive_create_job_run_with_setup(
            repo.path(),
            CreateAgentRequest::NewProject {
                project: test_project(repo.path()),
                custom_name: Some(clash.to_string()),
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            |paths| {
                let folder = paths
                    .worktrees_root
                    .join("repo")
                    .join("dependabot-cargo-tray-icon-0-26-1");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("mine.txt"), "do not touch").unwrap();
            },
        );
        let failure = run.failure.expect("the create is refused");
        assert!(
            failure.contains(
                "dependabot-cargo-tray-icon-0-26-1\" already exists, so dux left it alone"
            ),
            "{failure}"
        );
        assert!(
            run.progress.is_empty(),
            "nothing started: {:?}",
            run.progress
        );
        assert!(!crate::git::local_branch_exists(repo.path(), clash));

        // A folder dux is still removing is refused as that, not as somebody's.
        let worktrees = crate::worktree_ops::WorktreeOps::new();
        let removal = std::cell::RefCell::new(None);
        let run = drive_create_job_run_with(
            repo.path(),
            CreateAgentRequest::NewProject {
                project: test_project(repo.path()),
                custom_name: Some(clash.to_string()),
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            |paths| {
                let folder = paths
                    .worktrees_root
                    .join("repo")
                    .join("dependabot-cargo-tray-icon-0-26-1");
                std::fs::create_dir_all(&folder).unwrap();
                *removal.borrow_mut() = Some(worktrees.announce_removal(&folder));
            },
            CreateJobRegistries {
                worktrees: worktrees.clone(),
                ..Default::default()
            },
        );
        let failure = run.failure.expect("the create is refused");
        assert!(
            failure.contains("dux is removing the worktree at"),
            "{failure}"
        );
    }

    /// Drive `run_create_agent_job` for a `NewProject` request and return the
    /// `AgentSession` the job constructed.
    fn create_session_for(custom_name: Option<String>) -> AgentSession {
        let repo = init_test_repo();
        let project = test_project(repo.path());
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        drive_create_job(repo.path(), request)
    }

    /// Create a branch `name` (pointing at HEAD) in `repo` so an "attach to
    /// existing branch" path can find it.
    fn create_branch(repo: &Path, name: &str) {
        let out = crate::git::test_support::git_command()
            .args(["branch", name])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git branch {name} failed");
    }

    /// A minimal `AgentSession` rooted at `worktree` (a real git worktree so
    /// `head_commit`/`copy_uncommitted_changes` succeed), for the fork arms.
    fn fork_source_session(worktree: &Path) -> AgentSession {
        AgentSession {
            id: "src-1".to_string(),
            slot_tab_id: "src-1-slot".to_string(),
            provider: ProviderKind::new("cat"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_focused_tab: None,
            workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
                project_id: "proj-1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "src-branch".to_string(),
                initial_branch: "src-branch".to_string(),
                branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                worktree_path: worktree.to_string_lossy().to_string(),
            }),
        }
    }

    #[test]
    fn fork_without_a_name_fails_before_creating_a_worktree() {
        let repo = init_test_repo();
        let source = fork_source_session(repo.path());
        let run = drive_create_job_run(
            repo.path(),
            CreateAgentRequest::ForkSession {
                project: test_project(repo.path()),
                source_session: Box::new(source),
                source_label: "source".into(),
                custom_name: None,
            },
        );

        assert!(run.session.is_none());
        assert_eq!(
            run.failure.as_deref(),
            Some("Forking an agent requires choosing a name first.")
        );
        assert_eq!(run.progress, Vec::<String>::new());
    }

    #[test]
    fn new_project_without_commits_fails_with_initial_commit_guidance() {
        let repo = tempfile::tempdir().unwrap();
        git_in(repo.path(), &["init", "-b", "main"]);
        let run = drive_create_job_run(
            repo.path(),
            CreateAgentRequest::NewProject {
                project: test_project(repo.path()),
                custom_name: Some("agent".into()),
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
        );

        assert!(run.session.is_none());
        assert!(
            run.failure
                .as_deref()
                .is_some_and(|message| message.contains("has no commits yet"))
        );
    }

    /// A standalone create that fails must leave the user's folder exactly as it found
    /// it: nothing removed, nothing added; the injected failure is a provider that does not exist.
    #[test]
    fn a_failed_standalone_create_leaves_the_users_folder_exactly_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("notes.txt"), "mine\n").unwrap();
        let before = folder_snapshot(folder.path());

        let mut config = Config::default();
        config.providers.commands.insert(
            "ghost".to_string(),
            crate::config::ProviderCommandConfig {
                command: "dux-no-such-provider-binary".to_string(),
                ..Default::default()
            },
        );
        let run = drive_standalone_job(folder.path(), &config);

        assert!(
            run.failure.is_some(),
            "the create must fail so the rollback path is the one under test"
        );
        assert!(
            folder.path().is_dir(),
            "the folder itself must survive a failed create"
        );
        assert_eq!(
            folder_snapshot(folder.path()),
            before,
            "a failed standalone create must add and remove nothing in the user's folder"
        );
    }

    /// A standalone agent gets the GLOBAL environment, with no project overlay: the
    /// project-lookup paths fall through `unwrap_or_default` on a miss, yielding an empty environment.
    #[test]
    fn a_standalone_agent_launches_with_the_global_environment() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config
            .env
            .insert("DUX_TEST_GLOBAL".to_string(), "from-global".to_string());
        // A real, harmless binary: the launch request is only built once the
        // provider is found, and it exiting immediately is fine here.
        config.providers.commands.insert(
            "ghost".to_string(),
            crate::config::ProviderCommandConfig {
                command: "true".to_string(),
                ..Default::default()
            },
        );
        let run = drive_standalone_job(folder.path(), &config);

        let env = run.launch_env.expect("the launch request carries an env");
        assert!(
            env.iter()
                .any(|(k, v)| k == "DUX_TEST_GLOBAL" && v == "from-global"),
            "the global environment must reach a project-less agent, got {env:?}"
        );
    }

    /// Every entry under `path`, recursively, as sorted relative paths. Used to
    /// prove a failed create touched nothing.
    fn folder_snapshot(path: &Path) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                out.push(
                    p.strip_prefix(root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .to_string(),
                );
                if p.is_dir() {
                    walk(&p, root, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(path, path, &mut out);
        out.sort();
        out
    }

    /// Drive a standalone create to completion and collect what came back.
    fn drive_standalone_job(folder: &Path, config: &Config) -> StandaloneRun {
        drive_standalone_request(
            CreateAgentRequest::Standalone {
                folder: folder.to_path_buf(),
                title: "notes".to_string(),
                provider: ProviderKind::new("ghost"),
                working_copies: Vec::new(),
            },
            config,
        )
    }

    fn ghost_provider(command: &str) -> Config {
        let mut config = Config::default();
        config.providers.commands.insert(
            "ghost".to_string(),
            crate::config::ProviderCommandConfig {
                command: command.to_string(),
                ..Default::default()
            },
        );
        config
    }

    fn new_folder_request(root: &Path, name: &str) -> CreateAgentRequest {
        CreateAgentRequest::StandaloneInNewFolder {
            root: root.to_path_buf(),
            title: name.to_string(),
            provider: ProviderKind::new("ghost"),
        }
    }

    /// A standalone create in a new folder creates `<root>/<name>` and records
    /// that dux created it, with the identity the new directory has.
    #[test]
    fn a_new_folder_create_makes_the_folder_and_records_that_dux_made_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("agents");
        let run = drive_standalone_request(
            new_folder_request(&root, "brave-otter"),
            &ghost_provider("true"),
        );
        let session = run.launched.expect("the agent launches");
        let folder = std::fs::canonicalize(&root).unwrap().join("brave-otter");
        assert!(folder.is_dir());
        assert_eq!(session.folder_path(), Some(folder.to_str().unwrap()));
        assert_eq!(session.title.as_deref(), Some("brave-otter"));
        let crate::model::FolderRemovalRight::CreatedByDux { path, identity } =
            session.workspace.folder_removal_right()
        else {
            panic!("the record says dux created the folder");
        };
        assert_eq!(path, folder.to_str().unwrap());
        let numbers = crate::model::DirectoryIdentity::of(&folder).unwrap();
        assert_eq!(
            (identity.device, identity.inode),
            (numbers.device, numbers.inode)
        );
        let marker =
            std::fs::read_to_string(folder.join(crate::agent_folders::MARKER_FILE_NAME)).unwrap();
        assert!(marker.contains(&identity.mark.expect("a mark").to_hex()));
    }

    /// A name whose folder is already there is refused, and what is there is
    /// left exactly as it was.
    #[test]
    fn a_new_folder_create_refuses_a_name_that_is_already_there() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("agents");
        std::fs::create_dir_all(root.join("taken")).unwrap();
        std::fs::write(root.join("taken/mine.txt"), "mine").unwrap();
        let run =
            drive_standalone_request(new_folder_request(&root, "taken"), &ghost_provider("true"));
        let failure = run.failure.expect("refused");
        assert!(
            failure.ends_with(". A folder with that name is already there. Pick another name."),
            "{failure}"
        );
        assert!(failure.contains("taken"), "the path is named: {failure}");
        assert!(run.launched.is_none());
        assert_eq!(
            folder_snapshot(&root.join("taken")),
            vec!["mine.txt".to_string()]
        );
    }

    /// A folder an earlier create made and left before any agent was recorded
    /// in it, holding only its marker file, is taken over rather than refused.
    #[test]
    fn a_new_folder_create_takes_over_a_folder_an_earlier_create_left() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("agents");
        let left = crate::agent_folders::create_agent_folder(&root, "otter").unwrap();
        let run =
            drive_standalone_request(new_folder_request(&root, "otter"), &ghost_provider("true"));
        let session = run.launched.expect("the agent launches");
        let crate::model::FolderRemovalRight::CreatedByDux { path, identity } =
            session.workspace.folder_removal_right()
        else {
            panic!("the record says dux created the folder");
        };
        assert_eq!(Path::new(path), left.path);
        assert_ne!(identity.mark, left.identity.mark);
        let marker =
            std::fs::read_to_string(left.path.join(crate::agent_folders::MARKER_FILE_NAME))
                .unwrap();
        assert!(marker.contains(&identity.mark.expect("a mark").to_hex()));
    }

    /// A provider that cannot run is found before the folder is created, so
    /// nothing is left behind.
    #[test]
    fn a_new_folder_create_with_a_missing_provider_creates_no_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("agents");
        let run = drive_standalone_request(
            new_folder_request(&root, "otter"),
            &ghost_provider("dux-no-such-provider-binary"),
        );
        assert!(run.failure.is_some());
        assert!(!root.join("otter").exists());
    }

    /// A launch that fails after the folder was created takes the empty folder
    /// back, and keeps one anything was written into.
    #[test]
    fn a_failed_launch_takes_back_the_empty_folder_its_create_made() {
        let tmp = tempfile::tempdir().unwrap();
        let created = crate::agent_folders::create_agent_folder(tmp.path(), "otter").unwrap();
        let kept = crate::agent_folders::create_agent_folder(tmp.path(), "busy").unwrap();
        std::fs::write(kept.path.join("note"), "x").unwrap();
        for folder in [&created, &kept] {
            let mut session = new_agent_session(
                ProviderKind::new("ghost"),
                AgentWorkspace::Folder(FolderWorkspace {
                    folder_path: folder.path.to_string_lossy().into_owned(),
                    origin: crate::model::FolderOrigin::CreatedByDux(folder.identity),
                }),
                Some("otter".to_string()),
                Vec::new(),
            );
            session.desired_running = true;
            let request = AgentLaunchRequest {
                tab_id: session.slot_tab_id().to_owned(),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                resume: false,
                plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
                session,
                provider_config: crate::config::ProviderCommandConfig::default(),
                env: Vec::new(),
                project_env: None,
                identity: crate::term_identity::TerminalIdentity::default(),
                agent_environment: crate::agent_environment::AgentEnvironment::default(),
                pty_size: (24, 80),
                scrollback_lines: 100,
                kind: AgentLaunchKind::Create {
                    status_message: "made".into(),
                    status_warns: false,
                    status_notes: None,
                    pull_request_pin: None,
                    repo_path: String::new(),
                    owns_worktree: false,
                    startup_result: None,
                    status_op_id: "op".to_string(),
                    birth_identity: None,
                },
                wants_fullscreen: false,
                status_quiet: crate::statusline::QuietSurfaces::LOUD,
            };
            let _ = roll_back_failed_create(&request, None, "failed".into());
        }
        assert!(!created.path.exists(), "the empty folder goes");
        assert!(kept.path.join("note").exists(), "a folder with files stays");
    }

    /// A create's launch that fails in the person's own worktree leaves it as
    /// it was, and its failure sentence says so.
    #[test]
    fn a_failed_launch_in_the_persons_worktree_says_it_was_left_as_it_was() {
        let repo = init_test_repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let mine = persons_worktree(repo.path(), "mine", &elsewhere.path().join("mine"));
        let before = repository_state(repo.path(), &mine);
        let session = persons_worktree_session(
            &test_project(repo.path()),
            ProviderKind::new("ghost"),
            "mine",
            &mine,
        );
        let request = AgentLaunchRequest {
            tab_id: session.slot_tab_id().to_owned(),
            provider: session.provider.clone(),
            replaced_missing_provider: None,
            resume: false,
            plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
            session,
            provider_config: crate::config::ProviderCommandConfig {
                command: "dux-no-such-provider-binary".to_string(),
                ..Default::default()
            },
            env: Vec::new(),
            project_env: None,
            identity: crate::term_identity::TerminalIdentity::default(),
            agent_environment: crate::agent_environment::AgentEnvironment::default(),
            pty_size: (24, 80),
            scrollback_lines: 100,
            kind: AgentLaunchKind::Create {
                status_message: "made".into(),
                status_warns: false,
                status_notes: None,
                pull_request_pin: None,
                repo_path: repo.path().to_string_lossy().into_owned(),
                owns_worktree: false,
                startup_result: None,
                status_op_id: "op".to_string(),
                birth_identity: None,
            },
            wants_fullscreen: false,
            status_quiet: crate::statusline::QuietSurfaces::LOUD,
        };
        let (tx, rx) = mpsc::channel();
        let gate = crate::process_sessions::SpawnGate::new(
            crate::process_sessions::AgentProcessRegistry::default(),
            crate::worktree_ops::WorktreeOps::new(),
        );
        run_agent_launch_job(request, &tx, &gate);
        let failed = rx
            .try_iter()
            .find_map(|event| match event {
                WorkerEvent::AgentLaunchFailed(data) => Some(data.message.to_string()),
                _ => None,
            })
            .expect("the launch fails");
        assert!(
            failed.ends_with(&format!(
                "Your worktree {} was left as it was.",
                mine.display()
            )),
            "{failed}"
        );
        assert_eq!(repository_state(repo.path(), &mine), before);
    }

    fn drive_standalone_request(request: CreateAgentRequest, config: &Config) -> StandaloneRun {
        let tmp = tempfile::tempdir().unwrap();
        let paths = DuxPaths {
            config_path: tmp.path().join("config.toml"),
            sessions_db_path: tmp.path().join("sessions.sqlite3"),
            worktrees_root: tmp.path().join("worktrees"),
            lock_path: tmp.path().join("dux.lock"),
            socket_path: tmp.path().join("dux.sock"),
            root: tmp.path().to_path_buf(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        run_create_agent_job(
            request,
            paths,
            config,
            &tx,
            (80, 24),
            "op-standalone".to_string(),
            crate::term_identity::TerminalIdentity::default(),
            CreateJobRegistries::default(),
            crate::model::ConversationStart::Fresh,
        );
        let mut run = StandaloneRun::default();
        while let Ok(event) = rx.try_recv() {
            match event {
                WorkerEvent::CreateAgentFailed { message, .. } => {
                    run.failure = Some(message.to_string());
                }
                WorkerEvent::AgentLaunchReady(ready) => {
                    run.launch_env = Some(ready.request.env.clone());
                    run.launched = Some(ready.request.session.clone());
                }
                WorkerEvent::AgentLaunchFailed(failed) => {
                    run.launch_env = Some(failed.request.env.clone());
                    run.failure
                        .get_or_insert(failed.message.message().to_string());
                }
                _ => {}
            }
        }
        run
    }

    #[derive(Default)]
    struct StandaloneRun {
        failure: Option<String>,
        launch_env: Option<Vec<(String, String)>>,
        launched: Option<AgentSession>,
    }

    #[test]
    fn pull_request_arm_sets_title_and_initial_branch_from_typed_name() {
        // Attach to an existing local branch that holds the pull request's code.
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(repo.path(), &["branch", "--", "pr-agent", "origin/pr-head"]);
        let request = CreateAgentRequest::PullRequest {
            project: test_project(repo.path()),
            host: "github.com".to_string(),
            owner_repo: "owner/repo".to_string(),
            number: 42,
            title: "Fix the bug".to_string(),
            state: "OPEN".to_string(),
            head_branch: "pr-head".to_string(),
            custom_name: Some("pr-agent".to_string()),
            use_existing_branch: true,
            review_copy: crate::worker::ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        };
        let session = drive_create_job(repo.path(), request);
        // The typed name is durable identity (title) and names the branch; the
        // birth branch is recorded immutably and equals the created branch.
        assert_eq!(session.title.as_deref(), Some("pr-agent"));
        assert_eq!(session.branch_name().unwrap(), "pr-agent");
        assert_eq!(session.initial_branch().unwrap(), "pr-agent");
    }

    #[test]
    fn fork_session_arm_sets_title_and_initial_branch_from_typed_name() {
        let repo = init_test_repo();
        // The source worktree is the repo itself (a git dir with a HEAD commit).
        let source = fork_source_session(repo.path());
        let request = CreateAgentRequest::ForkSession {
            project: test_project(repo.path()),
            source_session: Box::new(source),
            source_label: "src agent".to_string(),
            custom_name: Some("forked-agent".to_string()),
        };
        let session = drive_create_job(repo.path(), request);
        assert_eq!(session.title.as_deref(), Some("forked-agent"));
        assert_eq!(session.branch_name().unwrap(), "forked-agent");
        assert_eq!(session.initial_branch().unwrap(), "forked-agent");
    }

    /// A worktree whose HEAD is detached has no branch to name an agent
    /// after: the create refuses it with the no-branch sentence, whatever
    /// branch name the request carried, and no agent is created.
    #[test]
    fn a_create_in_a_worktree_with_no_branch_checked_out_is_refused() {
        let repo = init_test_repo();
        let run_git = |dir: &Path, args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        };
        let detached = |paths: &DuxPaths, branch_name: &str, custom_name: Option<&str>| {
            let request = adopt_duxs_worktree(repo.path(), paths, custom_name);
            let CreateAgentRequest::ExistingManagedWorktree { worktree_path, .. } = &request else {
                unreachable!()
            };
            run_git(worktree_path, &["checkout", "-q", "--detach"]);
            match request {
                CreateAgentRequest::ExistingManagedWorktree {
                    project,
                    worktree_path,
                    custom_name,
                    ..
                } => CreateAgentRequest::ExistingManagedWorktree {
                    project,
                    worktree_path,
                    branch_name: branch_name.to_string(),
                    custom_name,
                },
                _ => unreachable!(),
            }
        };

        let run = drive_create_job_run_built(
            repo.path(),
            |paths| detached(paths, "detached deadbee", Some("agent-one")),
            CreateJobRegistries::default(),
        );
        let failure = run.failure.expect("a worktree with no branch is refused");
        assert!(failure.contains("adopted"), "{failure}");
        assert!(failure.contains("no branch checked out"), "{failure}");
        assert!(
            failure.contains("Check out a branch in it, then try again"),
            "{failure}"
        );
        assert!(run.session.is_none(), "no agent is created: {failure}");
        assert_eq!(run.failure_name, None, "nothing names an agent: {failure}");

        // On a branch, the create takes the branch the worktree has, not the
        // name the request carried, so no agent is named after a non-branch.
        let run = drive_create_job_run_built(
            repo.path(),
            |paths| {
                let request = adopt_duxs_worktree_named(repo.path(), paths, "on-a-branch", None);
                match request {
                    CreateAgentRequest::ExistingManagedWorktree {
                        project,
                        worktree_path,
                        custom_name,
                        ..
                    } => CreateAgentRequest::ExistingManagedWorktree {
                        project,
                        worktree_path,
                        branch_name: "detached deadbee".to_string(),
                        custom_name,
                    },
                    _ => unreachable!(),
                }
            },
            CreateJobRegistries::default(),
        );
        let session = run.session.expect("the agent on a branch is created");
        assert_eq!(session.branch_name(), Some("on-a-branch"));
        assert_eq!(session.initial_branch(), Some("on-a-branch"));
    }

    #[test]
    fn a_named_new_agent_stores_the_typed_name_as_title() {
        let session = create_session_for(Some("server-mode".to_string()));
        // The typed name is durable identity (title), and it also names the branch.
        assert_eq!(session.title.as_deref(), Some("server-mode"));
        assert_eq!(session.branch_name().unwrap(), "server-mode");
        // The birth branch is recorded immutably and equals the created branch.
        assert_eq!(session.initial_branch().unwrap(), "server-mode");
    }

    #[test]
    fn an_auto_named_agent_keeps_title_none() {
        let session = create_session_for(None);
        // An auto pet-name leaves title empty so the display keeps tracking the
        // branch, but the pet name still becomes the immutable initial branch.
        assert_eq!(session.title, None);
        assert_eq!(session.initial_branch(), session.branch_name());
        assert_ne!(session.branch_name().unwrap(), "");
    }

    // ── branch provenance ────────────────────────────────────────

    // Every create arm decides once whether the agent's branch is dux's to delete
    // later; getting it wrong destroys a user's branch, so every reachable outcome is pinned.

    #[test]
    fn a_fresh_agent_owns_the_branch_dux_minted_for_it() {
        let session = create_session_for(Some("fresh".to_string()));
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux
        );
    }

    #[test]
    fn attaching_to_an_existing_branch_records_it_as_pre_existing() {
        let repo = init_test_repo();
        create_branch(repo.path(), "develop");
        let request = CreateAgentRequest::NewProject {
            project: test_project(repo.path()),
            custom_name: Some("develop".to_string()),
            use_existing_branch: true,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let session = drive_create_job(repo.path(), request);
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::AttachedExisting,
            "the user's branch existed first, so deleting the agent must keep it"
        );
    }

    /// A made-up name that is already a branch is replaced by another one, not refused;
    /// only when every attempt is taken does the create give up, as for an occupied folder.
    #[test]
    fn a_generated_name_whose_folder_is_there_is_taken() {
        let repo = init_test_repo();
        let root = tempfile::tempdir().unwrap();
        assert!(!generated_name_is_taken(
            repo.path(),
            root.path(),
            "demo",
            "quiet-fox"
        ));
        std::fs::create_dir_all(git::managed_worktree_path(root.path(), "demo", "quiet-fox"))
            .unwrap();
        assert!(generated_name_is_taken(
            repo.path(),
            root.path(),
            "demo",
            "quiet-fox"
        ));
    }

    #[test]
    fn a_generated_name_that_is_a_branch_is_replaced() {
        let repo = init_test_repo();
        create_branch(repo.path(), "taken-name");
        let taken = |name: &str| git::branch_exists(repo.path(), name).is_some();
        let mut names = ["taken-name", "free-name"].into_iter();
        assert_eq!(
            free_generated_name(|| names.next().unwrap().to_string(), taken),
            Some("free-name".to_string())
        );
        assert_eq!(
            free_generated_name(|| "taken-name".to_string(), taken),
            None
        );
    }

    /// A create asked for with no name gets a generated one that is not a
    /// branch, and goes ahead.
    #[test]
    fn a_create_with_no_name_gets_a_free_generated_one() {
        let repo = init_test_repo();
        let request = CreateAgentRequest::NewProject {
            project: test_project(repo.path()),
            custom_name: None,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let session = drive_create_job(repo.path(), request);
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux
        );
    }

    /// The two refusals for a create whose name became a branch carry the name
    /// as a name, so a surface draws it as a chip.
    #[test]
    fn the_refusals_for_a_name_that_became_a_branch_carry_it_as_a_name() {
        assert_eq!(
            existing_branch_refusal("already-here").chip_names(),
            ["already-here"]
        );
        let picked = generated_name_taken_refusal("quiet-otter");
        assert_eq!(picked.chip_names(), ["quiet-otter"]);
        assert!(
            picked
                .message()
                .contains("\"quiet-otter\", became a branch"),
            "{picked}"
        );
    }

    #[test]
    fn a_create_whose_name_became_a_branch_unasked_is_refused() {
        // A branch of the agent's name that nobody agreed to attach to refuses the create
        // rather than handing that branch's history to the agent silently.
        let repo = init_test_repo();
        create_branch(repo.path(), "already-here");
        let request = CreateAgentRequest::NewProject {
            project: test_project(repo.path()),
            custom_name: Some("already-here".to_string()),
            // The dialog did not confirm attaching.
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(run.session.is_none(), "nothing was created");
        assert_eq!(
            run.failure.as_deref(),
            Some(existing_branch_refusal("already-here").message())
        );
    }

    #[test]
    fn a_pull_request_agent_attached_to_an_existing_branch_keeps_it() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(repo.path(), &["branch", "--", "pr-agent", "origin/pr-head"]);
        let request = CreateAgentRequest::PullRequest {
            project: test_project(repo.path()),
            host: "github.com".to_string(),
            owner_repo: "owner/repo".to_string(),
            number: 42,
            title: "Fix the bug".to_string(),
            state: "OPEN".to_string(),
            head_branch: "pr-head".to_string(),
            custom_name: Some("pr-agent".to_string()),
            use_existing_branch: true,
            review_copy: crate::worker::ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        };
        let session = drive_create_job(repo.path(), request);
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::AttachedExisting
        );
    }

    #[test]
    fn a_pull_request_agent_owns_a_branch_it_fetched() {
        // The fetch arm mints the local branch itself, so it is dux's to clean up;
        // leaving it behind is what makes recreating the agent collide.
        let (_origin, repo) = pr_repo_with_fake_origin();
        let session = drive_create_job(repo.path(), pull_request_request(repo.path(), None));
        assert_eq!(session.branch_name().unwrap(), "pr-head");
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux,
            "dux minted this local branch from the PR head"
        );
    }

    #[test]
    fn a_pull_request_agent_fetches_the_pull_request_head_when_origin_has_a_branch_of_that_name() {
        // `refs/remotes/origin/pr-head` is there, `refs/heads/pr-head` is not, and the
        // pull request's head is a different commit: the agent must run on the pull request.
        let (origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        let upstream_branch = pr_commit(origin.path());
        git_in(origin.path(), &["checkout", "--detach"]);
        git_in(
            origin.path(),
            &[
                "commit",
                "--allow-empty",
                "-m",
                "the pull request's own work",
            ],
        );
        git_in(origin.path(), &["update-ref", "refs/pull/42/head", "HEAD"]);
        assert_ne!(pr_commit(origin.path()), upstream_branch);
        assert!(
            !crate::git::local_branch_exists(repo.path(), "pr-head"),
            "the local branch must not exist before the create"
        );
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        let session = run.session.expect("a session");
        assert_eq!(
            git_stdout(Path::new(session.directory()), &["rev-parse", "HEAD"]),
            pr_commit(origin.path()),
            "the agent is on the pull request's code, not the upstream branch's"
        );
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux,
            "no local branch existed first, so this one is dux's to delete"
        );

        // The user's local branch is gone but an agent still has the code under
        // another name: it is pointed to, not copied.
        let agent_folder = PathBuf::from(session.directory());
        git_in(
            &agent_folder,
            &["branch", "-m", "pr-head", "pr-head-renamed"],
        );
        let mut again = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { agents, .. } = &mut again {
            agents.push(crate::worker::AgentAtWorktree {
                name: "earlier".to_string(),
                worktree_path: agent_folder.clone(),
            });
        }
        let refused = drive_create_job_run(repo.path(), again);
        let folder = crate::home_path::shorten_home(&agent_folder);
        assert_eq!(
            refused.failure.as_deref(),
            Some(
                format!(
                    "Agent \"earlier\" already has the code of PR #42: its branch \"pr-head-renamed\" at \"{folder}\" contains the pull request's head commit. Open a new tab in that agent instead of creating a second one."
                )
                .as_str()
            )
        );
        assert!(!crate::git::local_branch_exists(repo.path(), "pr-head"));
    }

    #[test]
    fn a_pull_request_agent_keeps_a_local_branch_the_user_already_had() {
        // The user had checked the PR branch out by hand and added a commit on top; the
        // arm finds the head inside it and the branch stays the user's.
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(
            repo.path(),
            &["checkout", "-b", "pr-head", "origin/pr-head"],
        );
        commit_local_work(repo.path(), 1);
        let own_tip = git_stdout(repo.path(), &["rev-parse", "HEAD"]);
        git_in(repo.path(), &["checkout", "main"]);
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head");
        assert_eq!(
            git_stdout(Path::new(session.directory()), &["rev-parse", "HEAD"]),
            own_tip,
            "the agent works on the user's branch, commit on top included"
        );
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::AttachedExisting,
            "the branch existed before the agent, so deleting the agent keeps it"
        );
        assert_eq!(
            git_stdout(repo.path(), &["for-each-ref", "refs/dux"]),
            "",
            "the ref the check used is gone"
        );

        // A free local branch that holds the code is not reused while an agent
        // already has that code under another name: the agent is pointed to.
        let agent_folder = PathBuf::from(session.directory());
        git_in(
            &agent_folder,
            &["branch", "-m", "pr-head", "pr-head-review-2"],
        );
        git_in(repo.path(), &["branch", "--", "pr-head", "origin/pr-head"]);
        let mut again = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { agents, .. } = &mut again {
            agents.push(crate::worker::AgentAtWorktree {
                name: "earlier".to_string(),
                worktree_path: agent_folder.clone(),
            });
        }
        let refused = drive_create_job_run(repo.path(), again);
        assert!(
            refused
                .failure
                .as_deref()
                .is_some_and(|f| f.starts_with("Agent \"earlier\" already has the code of PR #42: its branch \"pr-head-review-2\" at ")),
            "{:?}",
            refused.failure
        );

        // A local branch of the same name on an unrelated commit is not the
        // pull request: it stays where it was and the pull request gets a copy.
        let (origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["checkout", "-b", "pr-head"]);
        commit_local_work(repo.path(), 1);
        git_in(repo.path(), &["checkout", "main"]);
        let unrelated = git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]);
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head-review");
        assert_eq!(
            git_stdout(Path::new(session.directory()), &["rev-parse", "HEAD"]),
            pr_commit(origin.path())
        );
        assert_eq!(
            git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]),
            unrelated,
            "dux left the user's branch as it was"
        );
        let message = run.status_message.expect("a create message");
        assert!(
            message.ends_with(
                ". The agent is on its own branch \"pr-head-review\", so pushes from it go there, not to the pull request."
            ),
            "{message}"
        );
        assert!(
            !run.status_warns,
            "a diverged copy is never behind the branch"
        );

        // A local branch git cannot read is not reported as lacking the
        // commit: the copy says dux could not check.
        let (_origin, repo) = pr_repo_with_fake_origin();
        let blob = git_stdout(repo.path(), &["hash-object", "-w", "/dev/null"]);
        std::fs::write(
            repo.path().join(".git/refs/heads/pr-head"),
            format!("{blob}\n"),
        )
        .unwrap();
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head-review");
        let message = run.status_message.expect("a create message");
        assert!(
            message.ends_with("so pushes from it go there, not to the pull request."),
            "{message}"
        );
    }

    #[test]
    fn a_free_local_branch_behind_the_pull_request_is_moved_forward_and_reused() {
        let (origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(
            repo.path(),
            &["branch", "--", "pr-head", "origin/pr-head~1"],
        );
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        assert!(run.failure.is_none(), "{:?}", run.failure);
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head");
        assert_eq!(
            git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]),
            pr_commit(origin.path()),
            "the branch had no commits of its own, so it now is the pull request"
        );
        assert_eq!(
            git_stdout(Path::new(session.directory()), &["rev-parse", "HEAD"]),
            pr_commit(origin.path())
        );
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::AttachedExisting,
            "the branch was the user's, so deleting the agent keeps it"
        );
        assert_eq!(
            git_stdout(repo.path(), &["branch", "--list", "pr-head-review"]),
            "",
            "no copy is made"
        );
        let message = run.status_message.expect("a create message");
        assert!(
            message.ends_with(
                "Moved your local branch \"pr-head\" forward to the latest commit of PR #42, because it had no commits of its own."
            ),
            "{message}"
        );
    }

    #[test]
    fn a_branch_moved_forward_for_a_create_that_then_fails_goes_back_where_it_was() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(
            repo.path(),
            &["branch", "--", "pr-head", "origin/pr-head~1"],
        );
        let before = git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]);
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { project, .. } = &mut request {
            // Fails after the worktree exists, the way a create can at any
            // later step.
            project
                .env
                .insert("NOT A VALID NAME".to_string(), "x".to_string());
        }
        let run = drive_create_job_run(repo.path(), request);
        assert!(run.session.is_none() && run.failure.is_some());
        assert_eq!(
            git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]),
            before,
            "the user's branch is where they left it"
        );
    }

    #[test]
    fn an_agent_has_the_pull_requests_code_by_its_branch_or_its_tip_and_never_by_a_stacked_branch()
    {
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        let root = tempfile::tempdir().unwrap();
        let folder = |name: &str| root.path().canonicalize().unwrap().join(name);
        let agent_on = |name: &str, branch: &str| {
            let path = folder(name);
            git_in(
                repo.path(),
                &[
                    "worktree",
                    "add",
                    path.to_string_lossy().as_ref(),
                    "-b",
                    branch,
                    "origin/pr-head",
                ],
            );
            crate::worker::AgentAtWorktree {
                name: name.to_string(),
                worktree_path: path,
            }
        };
        let with_agents = |agents: Vec<crate::worker::AgentAtWorktree>, name: Option<&str>| {
            let mut request = pull_request_request(repo.path(), name);
            if let CreateAgentRequest::PullRequest { agents: slot, .. } = &mut request {
                *slot = agents;
            }
            request
        };

        // A pull request stacked on this one contains its head and is not it.
        let stacked = agent_on("stacked", "stack-2");
        commit_local_work(&stacked.worktree_path, 1);
        let run = drive_create_job_run(repo.path(), with_agents(vec![stacked], None));
        assert!(run.failure.is_none(), "{:?}", run.failure);

        // A name the user typed is no way around an agent that has the code.
        let (_origin, repo2) = pr_repo_with_fake_origin();
        git_in(repo2.path(), &["fetch", "origin"]);
        let path = folder("first");
        git_in(
            repo2.path(),
            &[
                "worktree",
                "add",
                path.to_string_lossy().as_ref(),
                "-b",
                "pr-head-review-2",
                "origin/pr-head",
            ],
        );
        commit_local_work(&path, 1);
        let mut typed = pull_request_request(repo2.path(), Some("my-own-name"));
        if let CreateAgentRequest::PullRequest { agents, .. } = &mut typed {
            agents.push(crate::worker::AgentAtWorktree {
                name: "first".to_string(),
                worktree_path: path,
            });
        }
        let refused = drive_create_job_run(repo2.path(), typed);
        assert!(
            refused.failure.as_deref().is_some_and(|f| f.starts_with(
                "Agent \"first\" already has the code of PR #42: its branch \"pr-head-review-2\""
            )),
            "{:?}",
            refused.failure
        );
        assert!(refused.session.is_none());
    }

    #[test]
    fn a_typed_review_copy_name_needs_the_agreement_and_any_other_typed_name_does_not() {
        let withheld = |repo: &Path, name: &str, consent| {
            let mut request = pull_request_request(repo, Some(name));
            if let CreateAgentRequest::PullRequest { review_copy, .. } = &mut request {
                *review_copy = consent;
            }
            request
        };
        let (_origin, repo) = pr_repo_with_fake_origin();
        let asked = drive_create_job_run(
            repo.path(),
            withheld(
                repo.path(),
                "pr-head-review-2",
                crate::worker::ReviewCopyConsent::Withheld,
            ),
        );
        assert!(asked.session.is_none());
        let Some(crate::status_text::StatusAsk::ReviewCopy(ask)) = &asked.failure_ask else {
            panic!("a copy name asks: {:?}", asked.failure);
        };
        assert_eq!(ask.warned, "typed:#42:pr-head-review-2:");
        assert!(
            !crate::git::local_branch_exists(repo.path(), "pr-head-review-2"),
            "nothing was made"
        );

        let agreed = drive_create_job_run(
            repo.path(),
            withheld(
                repo.path(),
                "pr-head-review-2",
                crate::worker::ReviewCopyConsent::Warned(ask.warned.clone()),
            ),
        );
        assert_eq!(
            agreed.session.expect("a session").branch_name().unwrap(),
            "pr-head-review-2"
        );

        let plain = drive_create_job_run(
            repo.path(),
            withheld(
                repo.path(),
                "my-own-name",
                crate::worker::ReviewCopyConsent::Withheld,
            ),
        );
        assert!(plain.failure.is_none(), "{:?}", plain.failure);
    }

    #[test]
    fn an_agreement_to_a_copy_does_not_cover_a_holder_that_is_no_longer_there() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        let live = format!("busy:#42:pr-head-review:{}|live", holder.display());
        std::fs::remove_dir_all(&holder).unwrap();
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { review_copy, .. } = &mut request {
            *review_copy = crate::worker::ReviewCopyConsent::Warned(live);
        }
        let run = drive_create_job_run(repo.path(), request);
        let Some(crate::status_text::StatusAsk::ReviewCopy(ask)) = &run.failure_ask else {
            panic!("the warning changed, so it asks again: {:?}", run.failure);
        };
        assert!(ask.warned.ends_with("|gone"), "{}", ask.warned);
    }

    #[test]
    fn a_create_that_needs_a_review_copy_asks_first_and_makes_it_only_for_what_was_agreed_to() {
        let how = " To go ahead anyway, tick Create a review copy and create the agent again.";
        let consequence = " Creating this agent from PR #42 needs a separate review copy on \"pr-head-review\", and pushes from this agent would land on \"pr-head-review\", not on the pull request.";

        // A branch with commits of its own, and one the pull request has moved
        // past while another working copy has it checked out.
        let (_origin, diverged) = pr_repo_with_fake_origin();
        git_in(diverged.path(), &["checkout", "-b", "pr-head"]);
        commit_local_work(diverged.path(), 1);
        git_in(diverged.path(), &["checkout", "main"]);

        let (_origin, busy) = pr_repo_with_fake_origin();
        git_in(busy.path(), &["fetch", "origin"]);
        let holder_root = tempfile::tempdir().unwrap();
        let holder = holder_root
            .path()
            .canonicalize()
            .unwrap()
            .join("first-agent");
        git_in(
            busy.path(),
            &[
                "worktree",
                "add",
                holder.to_string_lossy().as_ref(),
                "-b",
                "pr-head",
                "origin/pr-head~1",
            ],
        );

        let cases = [
            (
                diverged.path(),
                "diverged:#42:pr-head-review:".to_string(),
                format!(
                    "Branch \"pr-head\" has diverged from the pull request: each has commits the other lacks.{consequence}"
                ),
            ),
            (
                busy.path(),
                format!("busy:#42:pr-head-review:{}|live", holder.display()),
                format!(
                    "Branch \"pr-head\" is checked out at \"{}\".{consequence}",
                    crate::home_path::shorten_home(&holder)
                ),
            ),
        ];
        for (repo, warned, warning) in cases {
            let worktrees_before = worktree_paths(repo);
            let asking =
                pull_request_request_with_consent(repo, crate::worker::ReviewCopyConsent::Withheld);
            let refused = drive_create_job_run(repo, asking);
            assert_eq!(
                refused.failure.as_deref(),
                Some(format!("{warning}{how}").as_str())
            );
            let Some(crate::status_text::StatusAsk::ReviewCopy(asked)) = &refused.failure_ask
            else {
                panic!("the refusal must ask: {:?}", refused.failure_ask);
            };
            assert_eq!(asked.warned, warned);
            assert_eq!(
                crate::prose::Prose::from_segments(asked.warning.clone()).plain(),
                warning
            );
            assert!(refused.session.is_none());
            assert_eq!(
                worktree_paths(repo),
                worktrees_before,
                "nothing was created"
            );
            assert!(!crate::git::local_branch_exists(repo, "pr-head-review"));

            // A request that agrees with a flag is told the flag, not the box.
            let by_flag = pull_request_request_with_consent(
                repo,
                crate::worker::ReviewCopyConsent::WithheldByFlag,
            );
            let flagged = drive_create_job_run(repo, by_flag);
            assert_eq!(
                flagged.failure.as_deref(),
                Some(
                    format!(
                        "{warning} To go ahead anyway, run the command again with --review-copy."
                    )
                    .as_str()
                )
            );

            // Agreeing to a different copy than the one warned about asks again.
            let other = pull_request_request_with_consent(
                repo,
                crate::worker::ReviewCopyConsent::Warned(
                    "unknown:#42:pr-head-review:x".to_string(),
                ),
            );
            let again = drive_create_job_run(repo, other);
            assert!(again.session.is_none());
            assert!(again.failure_ask.is_some(), "{:?}", again.failure);

            // Agreeing to this one makes it.
            let agreed = pull_request_request_with_consent(
                repo,
                crate::worker::ReviewCopyConsent::Warned(warned.clone()),
            );
            let made = drive_create_job_run(repo, agreed);
            assert_eq!(
                made.session.expect("a session").branch_name().unwrap(),
                "pr-head-review"
            );
        }
    }

    #[test]
    fn a_fork_pull_request_owns_the_branch_the_fetch_minted() {
        // A FORK pull request: the head branch lives on someone else's repo, so origin
        // has `refs/pull/42/head` and no branch of that name; the branch the fetch mints is dux's.
        let (_origin, repo) = pr_repo_with_fake_origin_fork();
        git_in(repo.path(), &["fetch", "origin"]);
        assert!(
            crate::git::branch_exists(repo.path(), "pr-head").is_none(),
            "a fork PR's head branch is on no ref of origin's"
        );
        let session = drive_create_job(repo.path(), pull_request_request(repo.path(), None));
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux
        );
    }

    #[test]
    fn a_failed_pr_worktree_deletes_a_branch_the_attach_would_have_minted() {
        // The same-repo case again, this time with the worktree add failing.
        // Nothing local existed first, so nothing local may be left behind.
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        let run = drive_create_job_run_with_setup(
            repo.path(),
            pull_request_request(repo.path(), None),
            block_worktree_path,
        );
        assert!(run.failure.is_some(), "the worktree add must still fail");
        assert!(
            !crate::git::local_branch_exists(repo.path(), "pr-head"),
            "a local branch that did not exist before the create must not outlive it"
        );
    }

    /// A repo whose `origin` is a local repo carrying `refs/pull/42/head`, so
    /// the PR arm's fetch resolves without a network.
    fn pr_repo_with_fake_origin() -> (
        crate::test_scratch::ScratchDir,
        crate::test_scratch::ScratchDir,
    ) {
        let origin = init_test_repo();
        crate::git::test_support::git_command()
            .args(["checkout", "-b", "pr-head"])
            .current_dir(origin.path())
            .output()
            .unwrap();
        crate::git::test_support::git_command()
            .args(["commit", "--allow-empty", "-m", "pr work"])
            .current_dir(origin.path())
            .output()
            .unwrap();
        git_in(
            origin.path(),
            &["update-ref", "refs/pull/42/head", "refs/heads/pr-head"],
        );

        let repo = init_test_repo();
        git_in(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                origin.path().to_string_lossy().as_ref(),
            ],
        );
        (origin, repo)
    }

    /// The same fake origin with the head branch REMOVED: a fork's pull request from
    /// the base repo's view, reachable through `refs/pull/42/head` and no origin branch.
    fn pr_repo_with_fake_origin_fork() -> (
        crate::test_scratch::ScratchDir,
        crate::test_scratch::ScratchDir,
    ) {
        let (origin, repo) = pr_repo_with_fake_origin();
        git_in(origin.path(), &["checkout", "--detach"]);
        git_in(origin.path(), &["branch", "-D", "--", "pr-head"]);
        (origin, repo)
    }

    /// [`pull_request_request`] with no name typed, answering the review copy
    /// question with `consent`.
    fn pull_request_request_with_consent(
        repo: &Path,
        consent: crate::worker::ReviewCopyConsent,
    ) -> CreateAgentRequest {
        let mut request = pull_request_request(repo, None);
        if let CreateAgentRequest::PullRequest { review_copy, .. } = &mut request {
            *review_copy = consent;
        }
        request
    }

    fn pull_request_request(repo: &Path, custom_name: Option<&str>) -> CreateAgentRequest {
        CreateAgentRequest::PullRequest {
            project: test_project(repo),
            host: "github.com".to_string(),
            owner_repo: "owner/repo".to_string(),
            number: 42,
            title: "Fix the bug".to_string(),
            state: "OPEN".to_string(),
            head_branch: "pr-head".to_string(),
            custom_name: custom_name.map(str::to_string),
            use_existing_branch: false,
            // The tests of a copy are about the copy; the ones about asking
            // first take this away.
            review_copy: crate::worker::ReviewCopyConsent::Blanket,
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        }
    }

    /// [`pull_request_request`] asking to attach to an existing branch.
    fn pull_request_request_on_existing_branch(
        repo: &Path,
        custom_name: Option<&str>,
    ) -> CreateAgentRequest {
        let mut request = pull_request_request(repo, custom_name);
        if let CreateAgentRequest::PullRequest {
            use_existing_branch,
            ..
        } = &mut request
        {
            *use_existing_branch = true;
        }
        request
    }

    /// Put a plain file where the project's worktree folder wants to go, so the folder
    /// reads as absent and the worktree add fails deterministically, with no network or timing.
    fn block_worktree_path(paths: &DuxPaths) {
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        std::fs::write(paths.worktrees_root.join("repo"), b"in the way").unwrap();
    }

    #[test]
    fn a_failed_pr_worktree_deletes_the_branch_the_fetch_minted() {
        // The fetch mints `refs/heads/pr-head` before the worktree exists, so no session
        // and no provenance-driven rollback covers this window; left behind, the next create collides.
        let (_origin, repo) = pr_repo_with_fake_origin();
        let run = drive_create_job_run_with_setup(
            repo.path(),
            pull_request_request(repo.path(), None),
            block_worktree_path,
        );
        let failure = run
            .failure
            .as_deref()
            .expect("the worktree add must still fail loudly");
        assert!(
            failure.contains("Failed to create a worktree for PR #42"),
            "the error must still surface: {failure}"
        );
        assert!(
            !crate::git::local_branch_exists(repo.path(), "pr-head"),
            "the branch dux minted moments ago must not outlive the failed create"
        );
        assert_eq!(run.failure_name.as_deref(), Some("pr-head"));
    }

    #[test]
    fn a_failed_pr_worktree_keeps_a_branch_that_already_existed() {
        // Attaching means the branch was the user's first. A failed create
        // must not take it with it.
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(repo.path(), &["branch", "--", "pr-agent", "origin/pr-head"]);
        let run = drive_create_job_run_with_setup(
            repo.path(),
            pull_request_request_on_existing_branch(repo.path(), Some("pr-agent")),
            block_worktree_path,
        );
        assert!(run.failure.is_some(), "the worktree add must still fail");
        assert!(
            crate::git::local_branch_exists(repo.path(), "pr-agent"),
            "dux did not create this branch, so a failed create must keep it"
        );
    }

    // ── a pull request whose branch is checked out elsewhere ─────

    /// Check the pull request's branch out in a second worktree, the way a first agent
    /// on the pull request holds it; returns the folder keeping it alive and the worktree path.
    fn hold_pr_branch_in_another_worktree(repo: &Path) -> (tempfile::TempDir, PathBuf) {
        git_in(repo, &["fetch", "origin"]);
        let holder_root = tempfile::tempdir().unwrap();
        // The real path, the one git names the worktree by (macOS reaches the
        // temp folder through a symlink).
        let holder = holder_root
            .path()
            .canonicalize()
            .unwrap()
            .join("first-agent");
        git_in(
            repo,
            &[
                "worktree",
                "add",
                holder.to_string_lossy().as_ref(),
                "-b",
                "pr-head",
                "origin/pr-head",
            ],
        );
        (holder_root, holder)
    }

    /// Commit `count` empty commits in `worktree`, which the pull request on
    /// GitHub does not have.
    fn commit_local_work(worktree: &Path, count: usize) {
        for n in 0..count {
            git_in(
                worktree,
                &["commit", "--allow-empty", "-m", &format!("local work {n}")],
            );
        }
    }

    fn pr_commit(origin: &Path) -> String {
        git_stdout(origin, &["rev-parse", "refs/pull/42/head"])
    }

    /// Everything a worktree listing says, for "nothing was created" checks.
    fn worktree_paths(repo: &Path) -> Vec<PathBuf> {
        crate::git::list_worktrees(repo)
            .unwrap()
            .into_iter()
            .map(|w| w.path)
            .collect()
    }

    /// [`pull_request_request`] with no name typed, from a project whose agents
    /// are `agents`, each by its name and worktree.
    fn pull_request_request_among(repo: &Path, agents: &[(&str, &Path)]) -> CreateAgentRequest {
        let mut request = pull_request_request(repo, None);
        if let CreateAgentRequest::PullRequest { agents: known, .. } = &mut request {
            known.extend(
                agents
                    .iter()
                    .map(|(name, worktree)| crate::worker::AgentAtWorktree {
                        name: (*name).to_string(),
                        worktree_path: worktree.to_path_buf(),
                    }),
            );
        }
        request
    }

    /// A complete fresh copy's create `message` says where the pushes go and
    /// claims nothing it cannot know.
    fn assert_a_fresh_copy_says_where_pushes_go(message: &str) {
        assert!(
            message.ends_with(
                ". The agent is on its own branch \"pr-head-review\", so pushes from it go there, not to the pull request."
            ),
            "the note says where the pushes go: {message}"
        );
        assert!(
            !message.contains("It is linked"),
            "the worker cannot know the link will hold, so it never claims it: {message}"
        );
        assert!(
            !message.contains("This copy is missing"),
            "nothing is missing, so no count is claimed: {message}"
        );
    }

    #[test]
    fn a_pull_request_branch_checked_out_in_another_worktree_gets_a_fresh_copy() {
        let (origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        let busy_tip = git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]);

        // An agent that already has the pull request's code is pointed to, and
        // nothing is created.
        let worktrees_before = worktree_paths(repo.path());
        let held_by_agent = pull_request_request_among(repo.path(), &[("reviewer", &holder)]);
        let refused = drive_create_job_run(repo.path(), held_by_agent);
        let folder = crate::home_path::shorten_home(&holder);
        assert_eq!(
            refused.failure.as_deref(),
            Some(
                format!(
                    "Agent \"reviewer\" already has the code of PR #42: its branch \"pr-head\" at \"{folder}\" contains the pull request's head commit. Open a new tab in that agent instead of creating a second one."
                )
                .as_str()
            )
        );
        assert!(refused.session.is_none());
        assert_eq!(worktree_paths(repo.path()), worktrees_before);
        assert!(!crate::git::local_branch_exists(
            repo.path(),
            "pr-head-review"
        ));

        // With no agent among the project's agents, the same holder is just a
        // working copy somebody has: the fresh copy.
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head-review");
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux,
            "dux made the copy's branch, so it is dux's to delete"
        );
        let copy = Path::new(session.directory());
        assert_eq!(
            git_stdout(copy, &["rev-parse", "HEAD"]),
            pr_commit(origin.path()),
            "the copy is the pull request as GitHub shows it"
        );
        assert_eq!(
            git_stdout(copy, &["status", "--porcelain"]),
            "",
            "the copy starts clean"
        );
        assert_eq!(
            git_stdout(&holder, &["symbolic-ref", "--short", "HEAD"]),
            "pr-head",
            "the first agent's worktree is still on its branch"
        );
        assert_eq!(
            git_stdout(repo.path(), &["rev-parse", "refs/heads/pr-head"]),
            busy_tip,
            "the busy branch did not move"
        );
        let message = run.status_message.expect("a create message");
        let _ = folder;
        assert_a_fresh_copy_says_where_pushes_go(&message);
        assert_eq!(
            run.status_quiet,
            crate::statusline::QuietSurfaces::LOUD,
            "the screen cannot vouch for a fresh copy, so it speaks"
        );
        assert!(!run.status_warns, "a complete copy is an info");

        // An agent's branch that lacks the pull request's code is not the
        // code to point to either: the next free review name gets a copy.
        git_in(
            &holder,
            &[
                "reset",
                "--hard",
                &git_stdout(repo.path(), &["rev-parse", "main"]),
            ],
        );
        let diverged_agent = pull_request_request_among(repo.path(), &[("reviewer", &holder)]);
        let run = drive_create_job_run(repo.path(), diverged_agent);
        assert_eq!(
            run.session.expect("a session").branch_name().unwrap(),
            "pr-head-review-2"
        );

        // An earlier copy is an agent that already has the code, whichever
        // branch name it sits on: it is pointed to instead of a third copy.
        let with_earlier_copy =
            pull_request_request_among(repo.path(), &[("reviewer", &holder), ("first-copy", copy)]);
        let refused = drive_create_job_run(repo.path(), with_earlier_copy);
        let copy_folder = crate::home_path::shorten_home(copy);
        assert_eq!(
            refused.failure.as_deref(),
            Some(
                format!(
                    "Agent \"first-copy\" already has the code of PR #42: its branch \"pr-head-review\" at \"{copy_folder}\" contains the pull request's head commit. Open a new tab in that agent instead of creating a second one."
                )
                .as_str()
            )
        );
    }

    #[test]
    fn a_pull_request_branch_checked_out_in_the_project_folder_gets_a_fresh_copy() {
        let (origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(
            repo.path(),
            &["checkout", "-b", "pr-head", "origin/pr-head"],
        );

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head-review");
        assert_eq!(
            git_stdout(Path::new(session.directory()), &["rev-parse", "HEAD"]),
            pr_commit(origin.path())
        );
        assert_eq!(
            git_stdout(repo.path(), &["symbolic-ref", "--short", "HEAD"]),
            "pr-head",
            "the project folder is still on the branch"
        );
        let message = run.status_message.expect("a create message");
        assert!(
            message.ends_with("so pushes from it go there, not to the pull request."),
            "{message}"
        );
    }

    #[test]
    fn a_pull_request_branch_held_by_a_rebase_gets_a_fresh_copy() {
        let (origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        commit_local_work(&holder, 1);
        // A rebase that stops on its first step leaves the worktree detached,
        // listing no branch, while git still reserves `pr-head`.
        let out = crate::git::test_support::git_command()
            .args(["rebase", "--exec", "exit 1", "HEAD~1"])
            .current_dir(&holder)
            .output()
            .unwrap();
        assert!(!out.status.success(), "the rebase must stop part-way");

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        let session = run.session.expect("a session");
        assert_eq!(session.branch_name().unwrap(), "pr-head-review");
        assert_eq!(
            git_stdout(Path::new(session.directory()), &["rev-parse", "HEAD"]),
            pr_commit(origin.path())
        );
        assert!(
            holder.join(".git").exists()
                && git_stdout(repo.path(), &["worktree", "list", "--porcelain"])
                    .contains("detached"),
            "the rebase is left exactly where it stopped"
        );
    }

    #[test]
    fn a_pull_request_branch_held_by_a_worktree_whose_folder_is_gone_gets_a_fresh_copy() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        std::fs::remove_dir_all(&holder).unwrap();

        // An agent whose folder is gone is not one to point the user to.
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { agents, .. } = &mut request {
            agents.push(crate::worker::AgentAtWorktree {
                name: "reviewer".to_string(),
                worktree_path: holder.clone(),
            });
        }
        let run = drive_create_job_run(repo.path(), request);

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        assert_eq!(
            run.session.unwrap().branch_name().unwrap(),
            "pr-head-review"
        );
        let message = run.status_message.expect("a create message");
        assert!(
            message.ends_with("so pushes from it go there, not to the pull request."),
            "{message}"
        );
    }

    #[test]
    fn a_fresh_copy_skips_a_review_name_that_is_already_a_branch() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());
        create_branch(repo.path(), "pr-head-review");

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        assert_eq!(
            run.session.unwrap().branch_name().unwrap(),
            "pr-head-review-2"
        );
    }

    #[test]
    fn a_fresh_copy_skips_a_review_name_whose_folder_is_occupied() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());

        let run = drive_create_job_run_with_setup(
            repo.path(),
            pull_request_request(repo.path(), None),
            |paths| {
                std::fs::create_dir_all(paths.worktrees_root.join("repo").join("pr-head-review"))
                    .unwrap();
            },
        );

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        assert_eq!(
            run.session.unwrap().branch_name().unwrap(),
            "pr-head-review-2"
        );
    }

    /// Git stores refs as paths, so a branch below the review name, such as
    /// `pr-head-review/x`, keeps `pr-head-review` itself from being created.
    #[test]
    fn a_fresh_copy_skips_a_review_name_with_a_branch_below_it() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());
        create_branch(repo.path(), "pr-head-review/x");

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        assert_eq!(
            run.session.unwrap().branch_name().unwrap(),
            "pr-head-review-2"
        );
    }

    /// Only a folder certainly absent is free: when the question cannot be answered (the
    /// project's worktree folder is a file), the name counts as taken and nothing is fetched.
    #[test]
    fn a_fresh_copy_counts_a_review_folder_it_cannot_inspect_as_taken() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());
        let branches_before = branches_in(repo.path());

        let run = drive_create_job_run_with_setup(
            repo.path(),
            pull_request_request(repo.path(), None),
            |paths| std::fs::write(paths.worktrees_root.join("repo"), b"in the way").unwrap(),
        );

        let failure = run.failure.expect("the create must fail");
        assert!(
            failure.ends_with(
                " and every name up to \"pr-head-review-20\" is taken. Type another name for the agent from PR #42."
            ),
            "{failure}"
        );
        assert_eq!(
            branches_in(repo.path()),
            branches_before,
            "no branch is fetched"
        );
    }

    /// A pull request from a fork whose head branch is called `main`, while the project's
    /// own `main` has moved on: the copy is not behind it, so nothing is missing or warns.
    #[test]
    fn a_fork_pull_request_named_like_the_project_folders_branch_gets_no_missing_count() {
        let origin = init_test_repo();
        git_in(origin.path(), &["checkout", "--detach"]);
        git_in(
            origin.path(),
            &["commit", "--allow-empty", "-m", "fork work"],
        );
        git_in(origin.path(), &["update-ref", "refs/pull/42/head", "HEAD"]);
        git_in(origin.path(), &["checkout", "main"]);
        git_in(
            origin.path(),
            &["commit", "--allow-empty", "-m", "main moves on"],
        );
        let repo = init_test_repo();
        git_in(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                origin.path().to_string_lossy().as_ref(),
            ],
        );
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(repo.path(), &["reset", "--hard", "origin/main"]);
        let mut request = pull_request_request(repo.path(), Some("main"));
        if let CreateAgentRequest::PullRequest { head_branch, .. } = &mut request {
            *head_branch = "main".to_string();
        }

        let run = drive_create_job_run(repo.path(), request);

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        assert_eq!(run.session.unwrap().branch_name().unwrap(), "main-review");
        let message = run.status_message.expect("a create message");
        // git names a worktree by its real path, and macOS reaches the temp
        // folder through a symlink.
        assert!(
            message.starts_with("Created "),
            "no warning leads the line: {message}"
        );
        assert!(
            message.ends_with(
                ". The agent is on its own branch \"main-review\", so pushes from it go there, not to the pull request."
            ),
            "{message}"
        );
        assert!(!message.contains("missing"), "{message}");
        assert!(
            !run.status_warns,
            "an unrelated branch is no reason to warn"
        );
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    /// A project added from a LINKED worktree: its folder is that worktree, so the
    /// repository's own folder holding the branch is named by its path, never as the project folder.
    #[test]
    fn a_fresh_copy_in_a_project_on_a_linked_worktree_names_the_repository_folder_by_path() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(
            repo.path(),
            &["checkout", "-b", "pr-head", "origin/pr-head"],
        );
        let project_root = tempfile::tempdir().unwrap();
        let project_folder = project_root.path().join("project");
        git_in(
            repo.path(),
            &[
                "worktree",
                "add",
                project_folder.to_string_lossy().as_ref(),
                "main",
            ],
        );

        let run =
            drive_create_job_run(&project_folder, pull_request_request(&project_folder, None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        let message = run.status_message.expect("a create message");
        // git names a worktree by its real path, and macOS reaches the temp
        // folder through a symlink.
        assert!(
            message.ends_with("so pushes from it go there, not to the pull request."),
            "{message}"
        );
    }

    #[test]
    fn a_fresh_copy_with_every_review_name_taken_fails_and_creates_nothing() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());
        create_branch(repo.path(), "pr-head-review");
        for n in 2..=20 {
            create_branch(repo.path(), &format!("pr-head-review-{n}"));
        }
        let branches_before = branches_in(repo.path());
        let worktrees_before = worktree_paths(repo.path());

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        let failure = run.failure.expect("the create must fail");
        assert!(
            failure.starts_with("Branch \"pr-head\" is checked out at ")
                && failure.ends_with(
                    " and every name up to \"pr-head-review-20\" is taken. Type another name for the agent from PR #42."
                ),
            "the refusal says why and what to do: {failure}"
        );
        assert!(run.session.is_none());
        assert_eq!(
            branches_in(repo.path()),
            branches_before,
            "no branch is created"
        );
        assert_eq!(
            worktree_paths(repo.path()),
            worktrees_before,
            "no worktree is created"
        );
    }

    #[test]
    fn a_typed_name_checked_out_elsewhere_that_is_not_the_pr_branch_is_refused() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let branches_before = branches_in(repo.path());
        let worktrees_before = worktree_paths(repo.path());

        // `main` is checked out in the project folder.
        let run =
            drive_create_job_run(repo.path(), pull_request_request(repo.path(), Some("main")));

        let failure = run.failure.expect("the create must fail");
        // git names a worktree by its real path, and macOS reaches the temp
        // folder through a symlink.
        let folder = crate::home_path::shorten_home(&repo.path().canonicalize().unwrap());
        assert_eq!(
            failure,
            format!(
                "Branch \"main\" is checked out at \"{folder}\". Choose another name for the agent from PR #42."
            )
        );
        assert!(run.session.is_none());
        assert_eq!(
            branches_in(repo.path()),
            branches_before,
            "no branch is created"
        );
        assert_eq!(
            worktree_paths(repo.path()),
            worktrees_before,
            "no worktree is created"
        );
    }

    #[test]
    fn a_failed_fresh_copy_worktree_deletes_the_review_branch_the_fetch_minted() {
        // The busy-branch variant of `a_failed_pr_worktree_deletes_the_branch_the_fetch_minted`:
        // the name is free, the fetch mints the branch, and then git refuses to record the worktree.
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(
            repo.path(),
            &["checkout", "-b", "pr-head", "origin/pr-head"],
        );
        std::fs::write(repo.path().join(".git").join("worktrees"), b"in the way").unwrap();

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        let failure = run
            .failure
            .as_deref()
            .expect("the worktree step must fail loudly");
        assert!(
            failure.contains("Failed to create a worktree for PR #42"),
            "the error must still surface: {failure}"
        );
        assert_eq!(
            run.failure_name.as_deref(),
            Some("pr-head-review"),
            "the failure names the review copy, not the name asked for"
        );
        assert!(
            run.progress
                .iter()
                .any(|p| p.contains("into branch \"pr-head-review\"")),
            "the fetch ran into the review branch first: {:?}",
            run.progress
        );
        assert!(
            !crate::git::local_branch_exists(repo.path(), "pr-head-review"),
            "the branch dux minted moments ago must not outlive the failed create"
        );
    }

    #[test]
    fn a_fresh_copy_missing_commits_ends_in_a_warning_that_leads_with_the_count() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        commit_local_work(&holder, 2);

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        let message = run.status_message.expect("a create message");
        assert!(
            message.starts_with(
                "This copy is missing 2 commits that \"pr-head\" has and GitHub does not show yet. "
            ),
            "the warning goes first, so a two-row footer cannot cut it: {message}"
        );
        assert!(run.status_warns, "a copy that lacks work is a warning");
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    #[test]
    fn a_fresh_copy_missing_one_commit_says_commit_in_the_singular() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        commit_local_work(&holder, 1);

        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));

        let message = run.status_message.expect("a create message");
        assert!(
            message.starts_with("This copy is missing 1 commit that "),
            "{message}"
        );
    }

    #[test]
    fn a_typed_name_without_the_head_commit_is_refused_and_a_failed_fetch_creates_nothing() {
        // A typed name that is a local branch lacking the pull request's code
        // is refused, never filled with it.
        let (_origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["branch", "--", "pr-agent", "main"]);
        let worktrees_before = worktree_paths(repo.path());
        let run = drive_create_job_run(
            repo.path(),
            pull_request_request(repo.path(), Some("pr-agent")),
        );
        assert_eq!(
            run.failure.as_deref(),
            Some(
                "Branch \"pr-agent\" already exists and does not contain the head commit of PR #42. Choose another name for the agent from PR #42."
            )
        );
        assert_eq!(worktree_paths(repo.path()), worktrees_before);

        // A pull request origin no longer serves ends the create in the fetch
        // failure, before any local branch is reused.
        let (origin, repo) = pr_repo_with_fake_origin();
        git_in(repo.path(), &["fetch", "origin"]);
        git_in(repo.path(), &["branch", "--", "pr-head", "origin/pr-head"]);
        git_in(origin.path(), &["update-ref", "-d", "refs/pull/42/head"]);
        // A fetch can leave its check ref behind when it fails.
        git_in(
            repo.path(),
            &[
                "update-ref",
                "refs/dux/pull-request-check/42",
                "refs/heads/pr-head",
            ],
        );
        let worktrees_before = worktree_paths(repo.path());
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        let failure = run.failure.expect("the create must stop");
        assert!(
            failure.starts_with("Failed to fetch PR #42 from owner/repo: git fetch failed:"),
            "{failure}"
        );
        assert_eq!(
            git_stdout(repo.path(), &["for-each-ref", "refs/dux"]),
            "",
            "the check ref is removed even when the fetch fails"
        );
        assert_eq!(worktree_paths(repo.path()), worktrees_before);
    }

    #[test]
    fn pull_request_arm_titles_a_fresh_copy_after_its_new_branch() {
        // The busy-branch variant of `pull_request_arm_sets_title_and_initial_branch_from_typed_name`:
        // the copy is titled after the branch it got, so two sidebar rows do not both read `pr-head`.
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());

        let session = drive_create_job(
            repo.path(),
            pull_request_request(repo.path(), Some("pr-head")),
        );

        assert_eq!(session.title.as_deref(), Some("pr-head-review"));
        assert_eq!(session.branch_name().unwrap(), "pr-head-review");
        assert_eq!(session.initial_branch().unwrap(), "pr-head-review");
    }

    #[test]
    fn an_invalid_project_environment_removes_the_worktree_and_the_branch_dux_made() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { project, .. } = &mut request {
            project
                .env
                .insert("NOT A VALID NAME".to_string(), "x".to_string());
        }
        let worktrees_before = worktree_paths(repo.path());
        let mut copy_path = None;

        let run = drive_create_job_run_with_setup(repo.path(), request, |paths| {
            copy_path = Some(paths.worktrees_root.join("repo").join("pr-head-review"));
        });

        let failure = run.failure.expect("the create must fail");
        assert!(
            failure.starts_with("Invalid environment variables for project \"repo\""),
            "{failure}"
        );
        assert!(
            !copy_path.unwrap().exists(),
            "the worktree the failed create made is removed"
        );
        assert_eq!(worktree_paths(repo.path()), worktrees_before);
        assert!(
            !crate::git::local_branch_exists(repo.path(), "pr-head-review"),
            "the branch dux made for the failed create is deleted"
        );
    }

    /// Drive a create through the engine, the way either surface does, and
    /// feed every worker event back until the create settles.
    fn drive_create_through_engine(
        engine: &mut crate::engine::Engine,
        request: CreateAgentRequest,
    ) -> Vec<crate::engine::EventReaction> {
        drive_create_through_engine_launch(engine, request).0
    }

    /// Same, also handing back the launch request the job asked for, so a test
    /// sees the resume start the engine's decision gave it.
    fn drive_create_through_engine_launch(
        engine: &mut crate::engine::Engine,
        request: CreateAgentRequest,
    ) -> (
        Vec<crate::engine::EventReaction>,
        Option<crate::worker::AgentLaunchRequest>,
    ) {
        engine
            .config
            .providers
            .commands
            .entry("cat".to_string())
            .or_insert_with(|| crate::config::ProviderCommandConfig {
                command: "cat".to_string(),
                ..Default::default()
            });
        // A surface only creates an agent in a project it lists, and a launch landing
        // for an unlisted project is taken for one deleted mid-create and stopped.
        let project = match &request {
            CreateAgentRequest::NewProject { project, .. }
            | CreateAgentRequest::PullRequest { project, .. }
            | CreateAgentRequest::ForkSession { project, .. }
            | CreateAgentRequest::ExistingManagedWorktree { project, .. }
            | CreateAgentRequest::ExternalWorktree { project, .. } => Some(project.clone()),
            CreateAgentRequest::Standalone { .. }
            | CreateAgentRequest::StandaloneInNewFolder { .. } => None,
        };
        if let Some(project) = project
            && !engine.projects.iter().any(|known| known.id == project.id)
        {
            engine.projects.push(project);
        }
        engine
            .apply(crate::engine::Command::DispatchCreateAgentRequest {
                request: Box::new(request),
                busy_message: "Creating...".to_string().into(),
                term_size: (24, 80),
            })
            .expect("the dispatch is accepted");
        let mut reactions = Vec::new();
        let mut launch = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let event = engine
                .worker_rx
                .recv_timeout(remaining)
                .expect("the create settles in time");
            let settled = matches!(
                event,
                WorkerEvent::AgentLaunchReady(_)
                    | WorkerEvent::AgentLaunchFailed(_)
                    | WorkerEvent::CreateAgentFailed { .. }
            );
            if let WorkerEvent::AgentLaunchReady(data) = &event {
                launch = Some(data.request.clone());
            }
            reactions.push(engine.process_worker_event(event));
            if settled {
                return (reactions, launch);
            }
        }
    }

    /// The create op's keyed final among an engine run's reactions.
    fn create_final(reactions: &[crate::engine::EventReaction]) -> crate::engine::StatusUpdate {
        fn walk(reaction: &crate::engine::EventReaction) -> Option<crate::engine::StatusUpdate> {
            match reaction {
                crate::engine::EventReaction::Status(update) if update.key.is_some() => {
                    Some(update.clone())
                }
                crate::engine::EventReaction::Multi(all) => all.iter().rev().find_map(walk),
                _ => None,
            }
        }
        reactions
            .iter()
            .rev()
            .find_map(walk)
            .expect("the create resolves to a keyed final")
    }

    #[test]
    fn a_fresh_copy_is_pinned_to_its_pull_request_and_an_ordinary_create_is_not() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let (_origin, repo) = pr_repo_with_fake_origin();
        let reactions =
            drive_create_through_engine(&mut engine, pull_request_request(repo.path(), None));
        let ordinary_final = create_final(&reactions);
        assert_eq!(ordinary_final.tone, crate::statusline::StatusTone::Info);
        assert_eq!(
            ordinary_final.quiet_on,
            crate::statusline::QuietSurfaces::WEB,
            "an ordinary create stays quiet on the web only"
        );
        let ordinary = engine
            .sessions
            .iter()
            .find(|s| s.branch_name() == Some("pr-head"))
            .expect("the ordinary create committed")
            .id
            .clone();
        assert!(
            engine.attached_pr(&ordinary).is_none(),
            "an ordinary create finds its pull request by branch name, as before"
        );

        // The ordinary agent now holds `pr-head` with work of its own on top; a second
        // create from the same pull request is pointed at it, with the project's agents handed over.
        let first_worktree = PathBuf::from(
            engine
                .sessions
                .iter()
                .find(|s| s.id == ordinary)
                .unwrap()
                .directory(),
        );
        commit_local_work(&first_worktree, 2);
        let reactions =
            drive_create_through_engine(&mut engine, pull_request_request(repo.path(), None));
        let refused = create_final(&reactions);
        assert_eq!(refused.tone, crate::statusline::StatusTone::Error);
        assert!(
            refused.message.starts_with(
                "Agent \"pr-head\" already has the code of PR #42: its branch \"pr-head\" at "
            ),
            "{}",
            refused.message
        );
        assert_eq!(
            engine.sessions.len(),
            1,
            "the refused create made no second agent"
        );

        // The same working copy, once no agent of the project holds it, is just somebody's:
        // the pull request gets a copy, which lacks the two commits the holder added.
        engine.sessions.clear();
        let reactions =
            drive_create_through_engine(&mut engine, pull_request_request(repo.path(), None));
        let copy_final = create_final(&reactions);
        assert_eq!(
            copy_final.tone,
            crate::statusline::StatusTone::Warning,
            "a copy that lacks work ends in a warning: {}",
            copy_final.message
        );
        assert_eq!(copy_final.quiet_on, crate::statusline::QuietSurfaces::LOUD);
        assert!(
            copy_final
                .message
                .starts_with("This copy is missing 2 commits that \"pr-head\" has"),
            "{}",
            copy_final.message
        );
        assert!(
            copy_final.message.ends_with(
                " The agent is on its own branch \"pr-head-review\", so pushes from it go there, not to the pull request. It is linked to PR #42."
            ),
            "the link is claimed once it is made: {}",
            copy_final.message
        );
        let copy = engine
            .sessions
            .iter()
            .find(|s| s.branch_name() == Some("pr-head-review"))
            .expect("the fresh copy committed")
            .id
            .clone();
        // The integration is off here, so the pin is in the session database
        // only; memory mirrors pull requests only while they are shown.
        let pin = engine
            .session_store
            .load_agent_prs_of(&copy)
            .unwrap()
            .into_iter()
            .find(|row| row.attached)
            .expect("the copy is pinned to its pull request");
        assert_eq!(pin.number, 42);
        assert_eq!(pin.owner_repo, "owner/repo");
        assert_eq!(pin.state, crate::model::PrState::Open);
        assert_eq!(pin.title, "Fix the bug");
        let stored = engine.session_store.attached_prs_for_tests();
        assert!(
            stored
                .iter()
                .any(|row| row.session_id == copy && row.pr_number == 42),
            "the pin is persisted"
        );
    }

    /// The link is made in the engine after the worker says its piece, so a link that
    /// cannot be made must never be announced; an unparseable state makes it fail.
    #[test]
    fn a_fresh_copy_that_cannot_be_linked_says_so_and_never_claims_the_link() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, _holder) = hold_pr_branch_in_another_worktree(repo.path());
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { state, .. } = &mut request {
            *state = "DRAFTISH".to_string();
        }

        let reactions = drive_create_through_engine(&mut engine, request);

        let copy_final = create_final(&reactions);
        assert_eq!(
            copy_final.tone,
            crate::statusline::StatusTone::Warning,
            "an unlinked copy is something to act on: {}",
            copy_final.message
        );
        assert!(
            !copy_final.message.contains("It is linked"),
            "{}",
            copy_final.message
        );
        assert!(
            copy_final
                .message
                .contains(" dux could not link it to PR #42: ")
                && copy_final
                    .message
                    .ends_with(". Attach the pull request to the agent by hand."),
            "{}",
            copy_final.message
        );
        let copy = engine
            .sessions
            .iter()
            .find(|s| s.branch_name() == Some("pr-head-review"))
            .expect("the copy is committed all the same")
            .id
            .clone();
        assert!(engine.attached_pr(&copy).is_none());
    }

    /// A startup command that fails ends the create in a sticky error, and the create's
    /// notes still reach the user after that sentence.
    #[test]
    fn a_fresh_copy_whose_startup_command_fails_keeps_its_notes() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let (_origin, repo) = pr_repo_with_fake_origin();
        let (_holder_root, holder) = hold_pr_branch_in_another_worktree(repo.path());
        commit_local_work(&holder, 2);
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { project, .. } = &mut request {
            project.startup_command = Some("exit 3".to_string());
        }

        let reactions = drive_create_through_engine(&mut engine, request);

        let failed = create_final(&reactions);
        assert_eq!(failed.tone, crate::statusline::StatusTone::Error);
        assert!(failed.sticky, "a failed startup command stays on screen");
        assert!(
            failed
                .message
                .starts_with("Startup command failed for agent \"pr-head-review\": "),
            "the startup failure still leads: {}",
            failed.message
        );
        let (startup, notes) = failed
            .message
            .split_once(" Open the startup command logs for details. ")
            .unwrap_or_else(|| panic!("the notes follow the failure: {}", failed.message));
        assert!(!startup.contains("own branch"), "{}", failed.message);
        assert!(
            notes.starts_with(
                "This copy is missing 2 commits that \"pr-head\" has and GitHub does not show yet. The agent is on its own branch \"pr-head-review\", so pushes from it go there, not to the pull request."
            ),
            "{}",
            failed.message
        );
        assert!(
            notes.ends_with(" It is linked to PR #42."),
            "{}",
            failed.message
        );
    }

    /// Dispatches `request` to an engine and returns the message of the panic the
    /// dispatch ended in, or `None` when it returned.
    fn dispatch_panic_message(
        engine: &mut crate::engine::Engine,
        project: Project,
        request: CreateAgentRequest,
    ) -> Option<String> {
        engine.projects.push(project);
        let dispatched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.apply(crate::engine::Command::DispatchCreateAgentRequest {
                request: Box::new(request),
                busy_message: "Creating...".to_string().into(),
                term_size: (24, 80),
            })
        }));
        let payload = dispatched.err()?;
        Some(
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
                .unwrap_or_default(),
        )
    }

    /// The panic that names `folder` as the one in no scratch directory.
    fn assert_refused_for(message: Option<String>, folder: &Path) {
        let message = message.expect("the dispatch panicked");
        assert!(
            message.starts_with("a create-agent job runs git in ")
                && message.contains(&folder.display().to_string()),
            "not the admission's panic for {}: {message}",
            folder.display()
        );
    }

    /// A create's job runs git in its repository after the dispatch returns, so a
    /// repository in no scratch directory fails the test that dispatches the create,
    /// and the engine holds nothing of a create it refused.
    #[test]
    fn a_create_in_a_repository_no_scratch_directory_holds_fails_the_test_that_starts_it() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let repo = tempfile::tempdir().unwrap();
        let message = dispatch_panic_message(
            &mut engine,
            test_project(repo.path()),
            pull_request_request(repo.path(), None),
        );
        assert_refused_for(message, repo.path());
        assert!(engine.pending_create_ops.is_empty());
        assert!(!engine.is_in_flight(&crate::engine::InFlightKey::CreateAgent));
    }

    /// A managed create runs `git worktree add` under the engine's worktrees root,
    /// and the engine's own folder is usually dropped before the repository's.
    #[test]
    fn a_create_whose_worktrees_root_no_scratch_directory_holds_fails_the_test_that_starts_it() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let repo = crate::test_scratch::ScratchDir::new();
        let root = tempfile::tempdir().unwrap();
        engine.paths.worktrees_root = root.path().join("worktrees");
        let message = dispatch_panic_message(
            &mut engine,
            test_project(repo.path()),
            pull_request_request(repo.path(), None),
        );
        assert_refused_for(message, &engine.paths.worktrees_root);
    }

    /// A fork reads the source agent's worktree, wherever that is.
    #[test]
    fn a_fork_of_a_worktree_no_scratch_directory_holds_fails_the_test_that_starts_it() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let repo = crate::test_scratch::ScratchDir::new();
        let source = tempfile::tempdir().unwrap();
        let request = CreateAgentRequest::ForkSession {
            project: test_project(repo.path()),
            source_session: Box::new(fork_source_session(source.path())),
            source_label: "src agent".to_string(),
            custom_name: Some("forked-agent".to_string()),
        };
        let message = dispatch_panic_message(&mut engine, test_project(repo.path()), request);
        assert_refused_for(message, source.path());
    }

    /// An ordinary create whose startup command fails has no notes to add, so it
    /// says only what the failure and the log path say.
    #[test]
    fn a_create_whose_startup_command_fails_names_the_clone_only_when_there_was_one() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let (_origin, repo) = pr_repo_with_fake_origin();
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest { project, .. } = &mut request {
            project.startup_command = Some("exit 3".to_string());
        }

        let reactions = drive_create_through_engine(&mut engine, request);

        let failed = create_final(&reactions);
        assert_eq!(failed.tone, crate::statusline::StatusTone::Error);
        assert!(
            failed
                .message
                .ends_with(". Open the startup command logs for details."),
            "{}",
            failed.message
        );

        // The first agent of a clone says what the clone did, and that the
        // agent exists.
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let (_origin, repo) = pr_repo_with_fake_origin();
        let mut request = pull_request_request(repo.path(), None);
        if let CreateAgentRequest::PullRequest {
            project, cloned, ..
        } = &mut request
        {
            project.startup_command = Some("exit 3".to_string());
            *cloned = Some(crate::clone_project::ClonedFor {
                address: "https://github.com/owner/repo.git".to_string(),
                path: repo.path().to_path_buf(),
                project_name: "repo".to_string(),
                project_id: "p1".to_string(),
                agent_name: "pr-head".to_string(),
                mode: crate::clone_project::CloneMode::Clone,
                pull_request: None,
            });
        }
        let reactions = drive_create_through_engine(&mut engine, request);
        let failed = create_final(&reactions);
        assert!(failed.sticky);
        assert!(
            failed.message.starts_with(&format!(
                "Cloned https://github.com/owner/repo.git into {} and added project \"repo\". \
                 Agent \"pr-head\" was created, but its startup command failed: ",
                repo.path().display()
            )),
            "{}",
            failed.message
        );
        assert!(
            failed
                .message
                .ends_with(". Open the startup command logs for details."),
            "{}",
            failed.message
        );
    }

    #[test]
    fn a_forked_agent_owns_its_new_branch() {
        let repo = init_test_repo();
        let source = fork_source_session(repo.path());
        let request = CreateAgentRequest::ForkSession {
            project: test_project(repo.path()),
            source_session: Box::new(source),
            source_label: "src agent".to_string(),
            custom_name: Some("forked-agent".to_string()),
        };
        let session = drive_create_job(repo.path(), request);
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::CreatedByDux
        );
    }

    #[test]
    fn adopting_an_existing_worktree_adopts_its_branch_too() {
        let repo = init_test_repo();
        let run = drive_create_job_run_built(
            repo.path(),
            |paths| adopt_duxs_worktree(repo.path(), paths, None),
            CreateJobRegistries::default(),
        );
        let session = run.session.expect("the adopted worktree's agent");
        assert_eq!(
            session.branch_provenance().unwrap(),
            crate::model::BranchProvenance::Adopted,
            "the adopted worktree's branch predates the agent"
        );
    }

    /// Creating an agent from an existing worktree starts its provider in resume
    /// mode, so the conversation left in that folder continues.
    #[test]
    fn adopting_an_existing_worktree_resumes_the_conversation_in_it() {
        let repo = init_test_repo();
        let run = drive_create_job_run_built(
            repo.path(),
            |paths| adopt_duxs_worktree(repo.path(), paths, None),
            CreateJobRegistries::default(),
        );
        assert!(run.failure.is_none(), "{:?}", run.failure);
        assert!(run.resume, "the adopted worktree's conversation continues");
    }

    /// The dispatch must let the engine decide the adoption's start: a provider
    /// that can resume continues the conversation left in the worktree.
    #[test]
    fn the_dispatch_starts_an_adopted_worktree_in_resume_mode() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let repo = init_test_repo();
        let mut request = adopt_duxs_worktree(repo.path(), &engine.paths, None);
        if let CreateAgentRequest::ExistingManagedWorktree { project, .. } = &mut request {
            project.default_provider = ProviderKind::new("claude");
        }
        let (_reactions, launch) = drive_create_through_engine_launch(&mut engine, request);
        let launch = launch.expect("the create launches the project's provider");
        assert!(
            launch.resume,
            "claude has resume arguments, so adopting its worktree must continue the \
             conversation left in it"
        );
    }

    /// A provider that cannot resume its conversation gets a fresh launch even
    /// when the create adopts a worktree, and nothing records a resume for it.
    /// This is what proves the dispatch asks the engine: a start decided at the
    /// call site would resume whatever the provider.
    #[test]
    fn adopting_a_worktree_whose_provider_cannot_resume_starts_fresh() {
        let (mut engine, _engine_dir) = crate::engine::test_support::test_engine();
        let repo = init_test_repo();
        let mut request = adopt_duxs_worktree(repo.path(), &engine.paths, None);
        if let CreateAgentRequest::ExistingManagedWorktree { project, .. } = &mut request {
            project.default_provider = ProviderKind::new("copilot");
        }
        let (_reactions, launch) = drive_create_through_engine_launch(&mut engine, request);
        let launch = launch.expect("the create launches the project's provider");
        assert!(
            !launch.resume,
            "copilot ships without resume arguments, so it cannot pick a conversation back up"
        );
        assert!(
            engine.resumed_tab_runs.is_empty(),
            "a provider that cannot resume is not recorded as a resume: {:?}",
            engine.resumed_tab_runs
        );
    }

    /// Every branch in `repo`, as `git branch --list` sees them.
    fn branches_in(repo: &Path) -> String {
        let out = crate::git::test_support::git_command()
            .args(["branch", "--list"])
            .current_dir(repo)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    #[test]
    fn a_failed_attach_create_leaves_the_pre_existing_branch_alone() {
        // The create rollback must not delete a branch dux did not make: an attach makes
        // the directory but not the branch, so a failed create leaves the user's branch alone.
        let repo = init_test_repo();
        create_branch(repo.path(), "develop");
        let mut project = test_project(repo.path());
        project.default_provider = ProviderKind::new("definitely-not-a-real-command-dux");
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("develop".to_string()),
            use_existing_branch: true,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };

        let run = drive_create_job_run(repo.path(), request);

        assert!(
            run.failure.is_some(),
            "the unavailable provider must fail the job"
        );
        let branches = branches_in(repo.path());
        assert!(
            branches.contains("develop"),
            "the rollback must not delete a branch that existed before the agent: {branches}"
        );
    }

    #[test]
    fn a_failed_fresh_create_still_cleans_up_the_branch_it_minted() {
        // The other half of the gate: a branch dux created moments ago is dux's
        // to remove, or the retry collides with "branch already exists".
        let repo = init_test_repo();
        let mut project = test_project(repo.path());
        project.default_provider = ProviderKind::new("definitely-not-a-real-command-dux");
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("brand-new".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };

        let run = drive_create_job_run(repo.path(), request);

        assert!(run.failure.is_some(), "the job must fail");
        let branches = branches_in(repo.path());
        assert!(
            !branches.contains("brand-new"),
            "a branch dux minted for the failed agent must be cleaned up: {branches}"
        );
    }

    // ── uncommitted-changes copy and best-effort pull ────────────

    fn git_in(cwd: &Path, args: &[&str]) {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed in {}: {}",
            args,
            cwd.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn git_stdout(cwd: &Path, args: &[&str]) -> String {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn new_project_request(
        repo: &Path,
        pull: PreCreatePull,
        uncommitted: UncommittedCopy,
    ) -> CreateAgentRequest {
        CreateAgentRequest::NewProject {
            project: test_project(repo),
            custom_name: Some("copy-target".to_string()),
            use_existing_branch: false,
            pull_before_create: pull == PreCreatePull::PullFirst,
            copy_uncommitted_changes: uncommitted == UncommittedCopy::CopyIntoAgent,
            cloned: None,
        }
    }

    /// The launch's log line names the variables dux held back, never a value.
    #[test]
    fn a_launch_logs_the_names_it_held_back_and_never_a_value() {
        let repo = init_test_repo();
        // Cargo gives every test process this variable, and no group passes it.
        let value = std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo");
        let (run, logged) = crate::logger::capture_for_test(|| {
            drive_create_job_run(
                repo.path(),
                new_project_request(
                    repo.path(),
                    PreCreatePull::Skip,
                    UncommittedCopy::LeaveInProject,
                ),
            )
        });
        assert!(run.failure.is_none(), "creation must succeed");
        let line = logged
            .iter()
            .find(|line| line.contains("started without"))
            .unwrap_or_else(|| panic!("no line names what was held back: {logged:?}"));
        assert!(line.contains("CARGO_MANIFEST_DIR"), "{line}");
        assert!(
            logged.iter().all(|line| !line.contains(&value)),
            "{logged:?}"
        );
    }

    /// A plain create says only what the new row and its streaming pane already say, so
    /// the web stays quiet and the terminal UI gets the sentence; an attach speaks on both.
    #[test]
    fn a_plain_create_is_quiet_on_the_web_only_and_an_attach_is_loud() {
        let repo = init_test_repo();
        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::Skip,
                UncommittedCopy::LeaveInProject,
            ),
        );
        assert!(run.failure.is_none(), "creation must succeed");
        assert!(run.status_message.unwrap().starts_with("Created "));
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::WEB);

        let repo = init_test_repo();
        create_branch(repo.path(), "already-here");
        let attach = CreateAgentRequest::NewProject {
            project: test_project(repo.path()),
            custom_name: Some("already-here".to_string()),
            use_existing_branch: true,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), attach);
        assert!(run.failure.is_none(), "creation must succeed");
        assert!(run.status_message.unwrap().starts_with("Attached to "));
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    /// The two other creates whose whole answer is "a row appeared and its pane launched",
    /// from a pull request and from an existing managed worktree: quiet on the web only.
    #[test]
    fn the_pull_request_and_import_creates_are_quiet_on_the_web_only() {
        let (_origin, repo) = pr_repo_with_fake_origin();
        let run = drive_create_job_run(repo.path(), pull_request_request(repo.path(), None));
        assert!(run.failure.is_none(), "creation must succeed");
        assert!(
            run.status_message
                .as_deref()
                .expect("a create message")
                .contains("from PR #42")
        );
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::WEB);

        let repo = init_test_repo();
        let run = drive_create_job_run_built(
            repo.path(),
            |paths| adopt_duxs_worktree(repo.path(), paths, None),
            CreateJobRegistries::default(),
        );
        assert!(run.failure.is_none(), "creation must succeed");
        assert!(
            run.status_message
                .as_deref()
                .expect("a create message")
                .starts_with("Imported ")
        );
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::WEB);
    }

    /// The fork's sentence carries a copy rule the screen never shows: what
    /// travelled from the source, and what was deliberately left.
    #[test]
    fn the_fork_create_stays_loud() {
        let repo = init_test_repo();
        let run = drive_create_job_run(
            repo.path(),
            CreateAgentRequest::ForkSession {
                project: test_project(repo.path()),
                source_session: Box::new(fork_source_session(repo.path())),
                source_label: "src agent".to_string(),
                custom_name: Some("forked-agent".to_string()),
            },
        );
        assert!(run.failure.is_none(), "creation must succeed");
        assert!(
            run.status_message
                .as_deref()
                .expect("a create message")
                .contains("gitignored files are not copied")
        );
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    // ── an agent in the person's own worktree ─────────────────────

    /// `git worktree add -b <branch>` of a worktree at `path`, outside dux's
    /// folder, holding an untracked file; its canonical path.
    fn persons_worktree(repo: &Path, branch: &str, path: &Path) -> PathBuf {
        git_in(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
        std::fs::write(path.join("draft.txt"), "mine, uncommitted\n").unwrap();
        path.canonicalize().unwrap()
    }

    /// What git and the disk say of `repo` and its worktree at `worktree`:
    /// the worktree list, every branch with its commit, and every file of the
    /// worktree with its bytes.
    fn repository_state(repo: &Path, worktree: &Path) -> (String, String, Vec<(PathBuf, Vec<u8>)>) {
        let git_out = |args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let mut files = Vec::new();
        let mut folders = vec![worktree.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    files.push((path.clone(), std::fs::read(&path).unwrap()));
                }
            }
        }
        files.sort();
        (
            git_out(&["worktree", "list", "--porcelain"]),
            git_out(&[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads",
            ]),
            files,
        )
    }

    /// The request for an agent in the person's worktree at `path`.
    fn in_persons_worktree(project: Project, path: &Path) -> CreateAgentRequest {
        CreateAgentRequest::ExternalWorktree {
            project,
            worktree_path: path.to_path_buf(),
            branch_name: "as-listed".to_string(),
            custom_name: Some("in-place".to_string()),
            agents: Vec::new(),
            projects: Vec::new(),
        }
    }

    /// An agent in the person's worktree runs in that folder as it is: no
    /// worktree, branch or file is made, copied or changed, the project's
    /// startup command does not run, and the create's note says both.
    #[test]
    fn an_agent_in_the_persons_worktree_runs_in_it_as_it_is() {
        let repo = init_test_repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let mine = persons_worktree(repo.path(), "mine", &elsewhere.path().join("mine"));
        let mut project = test_project(repo.path());
        project.startup_command = Some("touch startup-ran".to_string());
        let before = repository_state(repo.path(), &mine);

        let run = drive_create_job_run(repo.path(), in_persons_worktree(project, &mine));

        assert_eq!(run.failure, None);
        let session = run.session.expect("the agent starts");
        assert_eq!(
            session.workspace.kind(),
            crate::model::AgentWorkspaceKind::External
        );
        assert_eq!(Path::new(session.directory()), mine);
        assert_eq!(session.branch_name(), Some("mine"));
        assert_eq!(session.title.as_deref(), Some("in-place"));
        assert!(!run.resume, "a new conversation");
        assert_eq!(session.started_providers, Vec::<String>::new());
        assert_eq!(repository_state(repo.path(), &mine), before);
        assert!(!mine.join("startup-ran").exists());
        let said = run.status_message.expect("a create message");
        assert!(
            said.contains("are your own: dux did not create them"),
            "{said}"
        );
        assert!(
            said.contains("does not run the project's startup command"),
            "{said}"
        );
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    /// An agent created in the person's worktree starts with the project's
    /// environment, as it does at every later launch while its folder is a
    /// worktree of the project's repository.
    #[test]
    fn an_agent_in_the_persons_worktree_gets_the_project_environment() {
        let repo = init_test_repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let mine = persons_worktree(repo.path(), "mine", &elsewhere.path().join("mine"));
        let mut project = test_project(repo.path());
        project
            .env
            .insert("PROJECT_ONLY".to_string(), "secret".to_string());

        let run = drive_create_job_run(repo.path(), in_persons_worktree(project, &mine));

        assert_eq!(run.failure, None);
        assert!(run.session.is_some());
        assert!(
            run.env
                .iter()
                .any(|(name, value)| name == "PROJECT_ONLY" && value == "secret"),
            "{:?}",
            run.env
        );
    }

    /// A create that fails after it was planned, here for a provider that is
    /// not installed, leaves the person's worktree as it was and says so.
    #[test]
    fn a_failed_create_in_the_persons_worktree_leaves_it_as_it_was() {
        let repo = init_test_repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let mine = persons_worktree(repo.path(), "mine", &elsewhere.path().join("mine"));
        let mut project = test_project(repo.path());
        project.default_provider = ProviderKind::new("definitely-not-a-real-command-dux");
        let before = repository_state(repo.path(), &mine);

        let run = drive_create_job_run(repo.path(), in_persons_worktree(project, &mine));

        let failure = run.failure.expect("the create fails");
        assert!(
            failure.ends_with(&format!(
                "Your worktree {} was left as it was.",
                mine.display()
            )),
            "{failure}"
        );
        assert!(run.session.is_none());
        assert_eq!(repository_state(repo.path(), &mine), before);
    }

    /// Every worktree no agent may start in as the person's own is refused
    /// with a sentence that says why, and nothing is made or changed.
    #[test]
    fn a_worktree_no_agent_may_start_in_is_refused_with_why() {
        let repo = init_test_repo();
        let canonical_repo = repo.path().canonicalize().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let held = persons_worktree(repo.path(), "held", &elsewhere.path().join("held"));
        let loose = persons_worktree(repo.path(), "loose", &elsewhere.path().join("loose"));
        git_in(&loose, &["checkout", "-q", "--detach"]);
        let gone = persons_worktree(repo.path(), "gone", &elsewhere.path().join("gone"));
        std::fs::remove_dir_all(&gone).unwrap();
        let other = persons_worktree(repo.path(), "other", &elsewhere.path().join("other"));
        let linked = persons_worktree(repo.path(), "linked", &elsewhere.path().join("linked"));

        let mut agent = fork_source_session(&held);
        agent.title = Some("busy-bee".to_string());
        agent.workspace = AgentWorkspace::External(crate::model::ExternalWorkspace {
            project_id: "proj-1".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "held".to_string(),
            initial_branch: "held".to_string(),
            worktree_path: held.to_string_lossy().into_owned(),
        });
        let mut other_project = test_project(&other);
        other_project.id = "proj-2".to_string();
        other_project.name = "elsewhere".to_string();
        let mut at_linked = test_project(&linked);
        at_linked.path = linked.to_string_lossy().into_owned();

        let refused = |request: CreateAgentRequest| {
            let before = crate::git::test_support::git_command()
                .args(["for-each-ref", "refs/heads"])
                .current_dir(repo.path())
                .output()
                .unwrap()
                .stdout;
            let run = drive_create_job_run(repo.path(), request);
            assert!(run.session.is_none());
            let after = crate::git::test_support::git_command()
                .args(["for-each-ref", "refs/heads"])
                .current_dir(repo.path())
                .output()
                .unwrap()
                .stdout;
            assert_eq!(before, after, "no branch is made");
            run.failure.expect("the create is refused")
        };
        let with = |path: &Path, edit: &dyn Fn(&mut CreateAgentRequest)| {
            let mut request = in_persons_worktree(test_project(repo.path()), path);
            edit(&mut request);
            refused(request)
        };
        let no_edit = |_: &mut CreateAgentRequest| {};

        let second = with(&held, &|request| {
            if let CreateAgentRequest::ExternalWorktree { agents, .. } = request {
                agents.push(agent.clone());
            }
        });
        assert!(
            second.starts_with("Agent \"busy-bee\" already works in worktree"),
            "{second}"
        );
        let own = with(&canonical_repo, &no_edit);
        assert!(
            own.contains("is the checkout of project \"repo\" itself"),
            "{own}"
        );
        let detached = with(&loose, &no_edit);
        assert!(detached.contains("has no branch checked out"), "{detached}");
        let missing = with(&gone, &no_edit);
        assert!(missing.contains("has no folder any more"), "{missing}");
        let another = with(&other, &|request| {
            if let CreateAgentRequest::ExternalWorktree { projects, .. } = request {
                projects.push(other_project.clone());
            }
        });
        assert!(
            another.contains("is the checkout of project \"elsewhere\""),
            "{another}"
        );
        let main = refused(in_persons_worktree(at_linked.clone(), &canonical_repo));
        assert!(
            main.contains("is the repository's main working tree"),
            "{main}"
        );
    }

    /// A worktree inside dux's own folder never becomes the person's own
    /// agent: one there is dux's, or must move out first; one made inside
    /// another worktree there is the person's and may.
    #[test]
    fn a_worktree_in_duxs_folder_becomes_the_persons_only_when_nested() {
        let repo = init_test_repo();
        let add = |path: &Path, branch: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            git_in(
                repo.path(),
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    branch,
                    path.to_str().unwrap(),
                ],
            );
        };
        let run = drive_create_job_run_built(
            repo.path(),
            |paths| {
                let dux_made = crate::test_git::add_dux_worktree(
                    repo.path(),
                    "dux-made",
                    &paths.worktrees_root.join("repo").join("dux-made"),
                    &paths.sessions_db_path,
                    "proj-1",
                );
                in_persons_worktree(test_project(repo.path()), &dux_made)
            },
            CreateJobRegistries::default(),
        );
        let failure = run.failure.expect("dux's own worktree is refused");
        assert!(failure.contains("is one dux made"), "{failure}");

        let run = drive_create_job_run_built(
            repo.path(),
            |paths| {
                let stray = paths.worktrees_root.join("old-name").join("stray");
                add(&stray, "stray");
                in_persons_worktree(test_project(repo.path()), &stray)
            },
            CreateJobRegistries::default(),
        );
        let failure = run
            .failure
            .expect("a stray worktree in dux's folder is refused");
        assert!(
            failure.contains("dux cannot tell whether it made it"),
            "{failure}"
        );

        // An older dux named a worktree's folder after its branch, slashes
        // kept, so one of its worktrees can lie inside another: that one is
        // never taken for the person's.
        let run = drive_create_job_run_built(
            repo.path(),
            |paths| {
                let outer = crate::test_git::add_dux_worktree(
                    repo.path(),
                    "feat",
                    &paths.worktrees_root.join("repo").join("feature"),
                    &paths.sessions_db_path,
                    "proj-1",
                );
                let legacy = outer.join("login");
                add(&legacy, "feature-login/x");
                in_persons_worktree(test_project(repo.path()), &legacy)
            },
            CreateJobRegistries::default(),
        );
        let failure = run
            .failure
            .expect("an older dux's nested worktree is refused");
        assert!(
            failure.contains("dux cannot tell whether it made it"),
            "{failure}"
        );
        assert!(run.session.is_none());

        let run = drive_create_job_run_built(
            repo.path(),
            |paths| {
                let outer = crate::test_git::add_dux_worktree(
                    repo.path(),
                    "outer",
                    &paths.worktrees_root.join("repo").join("outer"),
                    &paths.sessions_db_path,
                    "proj-1",
                );
                let nested = outer.join(".worktrees").join("nested");
                add(&nested, "nested");
                in_persons_worktree(test_project(repo.path()), &nested)
            },
            CreateJobRegistries::default(),
        );
        assert_eq!(run.failure, None);
        assert_eq!(
            run.session
                .expect("the nested worktree starts")
                .workspace
                .kind(),
            crate::model::AgentWorkspaceKind::External
        );
    }

    /// A creation note is a fact the screen does not show, so it makes even an
    /// otherwise quiet create speak.
    #[test]
    fn a_creation_note_makes_a_quiet_create_speak() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("keep.txt"), "on main\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "base"]);
        git_in(repo.path(), &["switch", "-c", "feature"]);
        std::fs::write(repo.path().join("feature-only.txt"), "feature\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "feature commit"]);
        std::fs::remove_file(repo.path().join("keep.txt")).unwrap();

        let mut project = test_project(repo.path());
        project.current_branch = "feature".to_string();
        let run = drive_create_job_run(
            repo.path(),
            CreateAgentRequest::NewProject {
                project,
                custom_name: Some("note-carrier".to_string()),
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: true,
                cloned: None,
            },
        );
        assert!(run.failure.is_none(), "creation must succeed");
        assert!(run.status_message.unwrap().contains("were not copied"));
        assert_eq!(run.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    /// A checkout holding many embedded repositories once produced a create toast
    /// listing every skipped path; the note names a bounded number and counts the rest.
    #[test]
    fn huge_changes_repro_skipped_paths_note_is_bounded() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "base"]);
        let nested_count = 40;
        for index in 0..nested_count {
            let nested = repo
                .path()
                .join(".claude/worktrees")
                .join(format!("agent-{index:032x}"));
            std::fs::create_dir_all(&nested).unwrap();
            git_in(&nested, &["init", "-q"]);
            std::fs::write(nested.join("a"), "x\n").unwrap();
        }

        let (run, logged) = crate::logger::capture_for_test(|| {
            drive_create_job_run(
                repo.path(),
                new_project_request(
                    repo.path(),
                    PreCreatePull::Skip,
                    UncommittedCopy::CopyIntoAgent,
                ),
            )
        });
        assert!(run.failure.is_none(), "creation must succeed");
        let status = run.status_message.unwrap();
        assert!(status.contains("were not copied"), "{status}");
        // The note promises dux.log lists every path, so the list is logged at
        // warn, which the default and quieter log levels still write.
        let listed = logged
            .iter()
            .find(|line| line.contains("skipped") && line.contains("agent-"))
            .unwrap_or_else(|| panic!("no log line lists the skipped paths: {logged:?}"));
        assert!(listed.starts_with("WARN "), "{listed}");
        for index in 0..nested_count {
            assert!(listed.contains(&format!("agent-{index:032x}")), "{listed}");
        }
        let named = (0..nested_count)
            .filter(|index| status.contains(&format!("agent-{index:032x}")))
            .count();
        assert!(
            named <= 5,
            "the note named {named} of {nested_count} skipped paths ({} chars): {status}",
            status.chars().count()
        );
        assert!(
            status.contains(&format!("{}", nested_count - named)),
            "the note must count the paths it does not name: {status}"
        );
    }

    /// The note names every path while there are few, then a fixed number and a count;
    /// each named path is a name rather than part of the words.
    #[test]
    fn skipped_paths_note_names_a_few_and_counts_the_rest() {
        let paths = |count: usize| -> Vec<String> {
            (0..count).map(|index| format!("dir/repo{index}")).collect()
        };
        let lead =
            "Some paths were not copied (submodules, embedded repositories, or special files): ";

        let one = skipped_paths_note(&paths(1));
        assert_eq!(one.message(), format!("{lead}dir/repo0."));
        let three = skipped_paths_note(&paths(3));
        assert_eq!(
            three.message(),
            format!("{lead}dir/repo0, dir/repo1, dir/repo2.")
        );
        let many = skipped_paths_note(&paths(40));
        assert_eq!(
            many.message(),
            format!(
                "{lead}dir/repo0, dir/repo1, dir/repo2, and 37 more (dux.log lists every one)."
            )
        );
        let names: Vec<String> = many
            .segments()
            .unwrap()
            .iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(names, ["dir/repo0", "dir/repo1", "dir/repo2"]);
    }

    /// Happy path: the checkout's dirt travels; gitignored files do not.
    #[test]
    fn fresh_agent_copies_uncommitted_changes_from_checkout() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "base"]);
        std::fs::write(repo.path().join("tracked.txt"), "dirty\n").unwrap();
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();
        std::fs::write(repo.path().join("junk.log"), "ignored\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::Skip,
                UncommittedCopy::CopyIntoAgent,
            ),
        );
        assert!(run.failure.is_none(), "creation must succeed");
        let worktree = PathBuf::from(run.session.as_ref().unwrap().directory());
        assert_eq!(
            std::fs::read_to_string(worktree.join("tracked.txt")).unwrap(),
            "dirty\n"
        );
        assert_eq!(
            std::fs::read_to_string(worktree.join("note.txt")).unwrap(),
            "untracked\n"
        );
        assert!(!worktree.join("junk.log").exists());
    }

    /// With the checkout on a different commit than the new worktree, applying the
    /// status delta would delete files the worktree legitimately has, so the guard skips the copy.
    #[test]
    fn fresh_agent_skips_copy_when_checkout_head_differs() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("keep.txt"), "on main\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "base"]);
        // Park the checkout on `feature` at a DIFFERENT commit, with an
        // uncommitted `rm` of a file that exists on `main`.
        git_in(repo.path(), &["switch", "-c", "feature"]);
        std::fs::write(repo.path().join("feature-only.txt"), "feature\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "feature commit"]);
        std::fs::remove_file(repo.path().join("keep.txt")).unwrap();

        let mut project = test_project(repo.path());
        project.current_branch = "feature".to_string();
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("copy-target".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: true,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(run.failure.is_none(), "creation must succeed");
        let session = run.session.unwrap();
        let worktree = PathBuf::from(session.directory());
        assert!(
            worktree.join("keep.txt").exists(),
            "the uncommitted rm must NOT be applied across different commits"
        );
        let status = run.status_message.unwrap();
        assert!(
            status.contains("were not copied"),
            "the skip must be visible in the status message, got: {status}"
        );
    }

    /// Ticking "copy my uncommitted changes" must not move the user's branch:
    /// with the pull off there is no switch at all.
    #[test]
    fn copy_only_creation_does_not_switch_the_shared_checkout() {
        let repo = init_test_repo();
        git_in(repo.path(), &["switch", "-c", "feature"]);
        assert_eq!(
            git_stdout(repo.path(), &["symbolic-ref", "--short", "HEAD"]),
            "feature"
        );

        let mut project = test_project(repo.path());
        project.current_branch = "feature".to_string();
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("copy-target".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: true,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(run.failure.is_none(), "creation must succeed");
        assert_eq!(
            git_stdout(repo.path(), &["symbolic-ref", "--short", "HEAD"]),
            "feature",
            "a copy-only creation must not switch the shared checkout"
        );
    }

    #[test]
    fn fresh_agent_with_copy_disabled_copies_nothing() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::Skip,
                UncommittedCopy::LeaveInProject,
            ),
        );
        assert!(run.failure.is_none(), "creation must succeed");
        let worktree = PathBuf::from(run.session.as_ref().unwrap().directory());
        assert!(!worktree.join("note.txt").exists());
    }

    /// A failed pull is a warning note, not a creation failure.
    #[test]
    fn fresh_agent_creation_survives_pull_failure() {
        let repo = init_test_repo();
        git_in(
            repo.path(),
            &["remote", "add", "origin", "/nonexistent/dux-test-origin"],
        );

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );
        assert!(run.failure.is_none(), "creation must survive a failed pull");
        let status = run.status_message.unwrap();
        assert!(
            status.contains("Warning: could not fetch \"main\" from origin")
                && status.contains("starts from the local branch as it is"),
            "the fetch failure must be visible in the status message, got: {status}"
        );
        assert!(
            !status.contains('\n') && !status.contains("fatal") && !status.contains("/nonexistent"),
            "git's own text stays in dux.log: {status}"
        );
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(
            git_stdout(&worktree, &["rev-parse", "HEAD"]),
            git_stdout(repo.path(), &["rev-parse", "main"]),
            "the agent starts from the local branch"
        );
    }

    /// Both sides moved on: the agent starts from origin's latest commit, the project's
    /// own checkout and branch stay where they are, and the notice says so in a sentence.
    #[test]
    fn fresh_agent_starts_from_origins_latest_when_the_local_branch_has_diverged() {
        let repo = init_test_repo();
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        for name in ["local-one.txt", "local-two.txt"] {
            std::fs::write(repo.path().join(name), "local\n").unwrap();
            git_in(repo.path(), &["add", "-A"]);
            git_in(repo.path(), &["commit", "-m", name]);
        }
        let staging = tempfile::tempdir().unwrap();
        git_in(
            staging.path(),
            &["clone", bare.path().to_str().unwrap(), "."],
        );
        git_in(staging.path(), &["config", "user.name", "test"]);
        git_in(staging.path(), &["config", "user.email", "t@t"]);
        for name in ["origin-one.txt", "origin-two.txt", "origin-three.txt"] {
            std::fs::write(staging.path().join(name), "origin\n").unwrap();
            git_in(staging.path(), &["add", "-A"]);
            git_in(staging.path(), &["commit", "-m", name]);
        }
        git_in(staging.path(), &["push", "origin", "main"]);
        let origin_tip = git_stdout(bare.path(), &["rev-parse", "main"]);
        let local_tip = git_stdout(repo.path(), &["rev-parse", "main"]);

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(git_stdout(&worktree, &["rev-parse", "HEAD"]), origin_tip);
        assert!(worktree.join("origin-three.txt").exists());
        assert!(!worktree.join("local-two.txt").exists());
        assert_eq!(git_stdout(repo.path(), &["rev-parse", "main"]), local_tip);
        assert_eq!(git_stdout(repo.path(), &["rev-parse", "HEAD"]), local_tip);
        assert!(repo.path().join("local-two.txt").exists());
        assert!(!repo.path().join("origin-one.txt").exists());
        let status = run.status_message.unwrap();
        assert!(
            status.contains(
                "\"main\" has 2 commits that origin lacks and origin has 3 commits that \"main\" lacks"
            ) && status.contains("started from origin's latest")
                && status.contains("\"main\" was left as it is")
                && status.contains("terminal"),
            "the notice names both counts, where the agent started and the repair: {status}"
        );
        assert!(
            !status.contains("hint:") && !status.contains("fatal") && !run.status_warns,
            "a notice, with none of git's advice and not a failure: {status}"
        );
        // What the agent's branch shows afterwards: its commits are origin's, so none count as unpushed.
        let branch = git_stdout(&worktree, &["symbolic-ref", "--short", "HEAD"]);
        let unpushed = crate::git::unpushed_commit_count(repo.path(), &[branch.as_str()]).unwrap();
        assert_eq!(
            unpushed.count, 0,
            "origin's commits are not the agent's to push"
        );
    }

    /// A leading branch origin has never had (a project added on a local feature
    /// branch) has nothing to pull: the pull is skipped quietly rather than reported as a failure.
    #[test]
    fn fresh_agent_skips_the_pull_quietly_when_origin_has_no_such_branch() {
        let repo = init_test_repo();
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        git_in(repo.path(), &["switch", "-c", "feature"]);

        let mut project = test_project(repo.path());
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "feature".to_string();
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("local-base".to_string()),
            use_existing_branch: false,
            pull_before_create: true,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        assert!(run.session.is_some(), "the agent is created");
        let status = run.status_message.unwrap();
        assert!(
            !status.contains("Warning"),
            "a branch origin never had is not a pull failure: {status}"
        );
    }

    /// Asking origin whether it has the branch is part of the create the user started,
    /// so a wallet's password program signs it in once, and an absent branch is skipped quietly.
    #[test]
    fn the_branch_check_before_a_pull_may_be_answered_by_the_users_password_program() {
        use crate::git::askpass_fixtures::{
            credential_wanting_remote, recording_askpass, runs_here_without_the_developers_prompts,
            times_asked,
        };
        if !runs_here_without_the_developers_prompts(
            "agent_job::tests::the_branch_check_before_a_pull_may_be_answered_by_the_users_password_program",
        ) {
            return;
        }
        let repo = init_test_repo();
        let main = git_stdout(repo.path(), &["rev-parse", "main"]);
        let (url, _) = credential_wanting_remote(Some(format!("{main}\trefs/heads/main\n")));
        let url = url.replacen("http://", "http://user@", 1);
        let wallet = tempfile::tempdir().unwrap();
        let askpass = recording_askpass(wallet.path(), "stored");
        git_in(repo.path(), &["remote", "add", "origin", &url]);
        git_in(repo.path(), &["config", "core.askPass", &askpass]);
        git_in(repo.path(), &["switch", "-c", "feature"]);

        let mut project = test_project(repo.path());
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "feature".to_string();
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("local-base".to_string()),
            use_existing_branch: false,
            pull_before_create: true,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);

        assert!(run.session.is_some(), "the agent is created");
        let status = run.status_message.unwrap();
        assert!(
            !status.contains("Warning"),
            "a branch origin never had is not a pull failure: {status}"
        );
        assert_eq!(times_asked(wallet.path()), 1, "asked once, by the check");
    }

    /// Whether origin has the branch is asked of origin itself: a clone that
    /// has never fetched it still pulls the newer commit.
    #[test]
    fn fresh_agent_pulls_a_branch_origin_has_even_when_this_clone_never_fetched_it() {
        let repo = init_test_repo();
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        // Someone else pushes a newer commit from their own clone.
        let other = tempfile::tempdir().unwrap();
        git_in(other.path(), &["clone", bare.path().to_str().unwrap(), "."]);
        git_in(other.path(), &["config", "user.name", "test"]);
        git_in(other.path(), &["config", "user.email", "t@t"]);
        std::fs::write(other.path().join("upstream.txt"), "newer\n").unwrap();
        git_in(other.path(), &["add", "-A"]);
        git_in(other.path(), &["commit", "-m", "newer upstream"]);
        git_in(other.path(), &["push", "origin", "main"]);
        // And this clone holds no tracking ref for it.
        git_in(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );

        assert!(
            run.failure.is_none(),
            "creation must succeed: {:?}",
            run.failure
        );
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert!(
            worktree.join("upstream.txt").exists(),
            "the pull must have run and brought in origin's newer commit"
        );
    }

    /// A local branch that is only ahead of origin has nothing to repair: no notice, and the
    /// agent starts from the local branch as before.
    #[test]
    fn fresh_agent_from_a_local_branch_ahead_of_origin_says_nothing_of_divergence() {
        let repo = init_test_repo();
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        std::fs::write(repo.path().join("local.txt"), "local\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "local"]);

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );

        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(
            git_stdout(&worktree, &["rev-parse", "HEAD"]),
            git_stdout(repo.path(), &["rev-parse", "main"])
        );
        let status = run.status_message.unwrap();
        assert!(
            !status.contains("origin lacks") && !status.contains("Warning"),
            "{status}"
        );
    }

    /// Puts `main` and origin's `main` on different commits, one here and two there; the
    /// caller keeps the bare origin alive.
    fn diverge_from_origin(repo: &Path) -> tempfile::TempDir {
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo,
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo, &["push", "origin", "main"]);
        let shared = git_stdout(repo, &["rev-parse", "HEAD"]);
        git_in(repo, &["commit", "--allow-empty", "-m", "origin one"]);
        git_in(repo, &["commit", "--allow-empty", "-m", "origin two"]);
        git_in(repo, &["push", "origin", "main"]);
        git_in(repo, &["reset", "--hard", "--quiet", &shared]);
        git_in(repo, &["commit", "--allow-empty", "-m", "local one"]);
        bare
    }

    /// A diverged create that copies and has a change to copy starts from the local branch,
    /// carries the change, and says why and how far behind origin the agent is.
    #[test]
    fn a_diverged_create_that_copies_changes_starts_from_the_local_branch() {
        let repo = init_test_repo();
        let _bare = diverge_from_origin(repo.path());
        let local_tip = git_stdout(repo.path(), &["rev-parse", "main"]);
        std::fs::write(repo.path().join("mine.txt"), "uncommitted\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::CopyIntoAgent,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(git_stdout(&worktree, &["rev-parse", "HEAD"]), local_tip);
        assert_eq!(
            std::fs::read_to_string(worktree.join("mine.txt")).unwrap(),
            "uncommitted\n"
        );
        assert!(repo.path().join("mine.txt").exists());
        let status = run.status_message.unwrap();
        assert!(
            status.contains(
                "The agent started from the local \"main\" so that the project checkout's uncommitted changes could be copied into it, and as \"main\" has 1 commit that origin lacks and origin has 2 commits that \"main\" lacks, the agent is behind origin."
            ),
            "{status}"
        );
        assert!(
            !status.contains("origin's latest") && !status.contains("not copied"),
            "{status}"
        );
    }

    /// With the copy on and nothing to copy, the agent starts from origin's latest and
    /// nothing is said about copying.
    #[test]
    fn a_diverged_start_with_nothing_uncommitted_says_nothing_of_copying() {
        let repo = init_test_repo();
        let _bare = diverge_from_origin(repo.path());

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::CopyIntoAgent,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(
            git_stdout(&worktree, &["rev-parse", "HEAD"]),
            git_stdout(repo.path(), &["rev-parse", "refs/remotes/origin/main"])
        );
        let status = run.status_message.unwrap();
        assert!(
            status.contains("started from origin's latest") && !status.contains("copied"),
            "{status}"
        );
    }

    /// A change the copy never carries, a dirty submodule, does not hold the agent on the
    /// local branch, and the create does not claim a copy.
    #[test]
    fn a_diverged_start_with_only_a_dirty_submodule_starts_from_origin() {
        let repo = init_test_repo();
        crate::git::test_support::add_dirty_submodule(repo.path());
        let _bare = diverge_from_origin(repo.path());

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::CopyIntoAgent,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(
            git_stdout(&worktree, &["rev-parse", "HEAD"]),
            git_stdout(repo.path(), &["rev-parse", "refs/remotes/origin/main"])
        );
        let status = run.status_message.unwrap();
        assert!(
            status.contains("started from origin's latest") && !status.contains("copied"),
            "{status}"
        );
    }

    /// With the copy off, a change in the checkout does not hold the agent back: it starts
    /// from origin's latest, the change stays in the project, and copying is not mentioned.
    #[test]
    fn a_diverged_create_that_does_not_copy_starts_from_origin_and_says_nothing_of_copying() {
        let repo = init_test_repo();
        let _bare = diverge_from_origin(repo.path());
        std::fs::write(repo.path().join("mine.txt"), "uncommitted\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(
            git_stdout(&worktree, &["rev-parse", "HEAD"]),
            git_stdout(repo.path(), &["rev-parse", "refs/remotes/origin/main"])
        );
        assert!(!worktree.join("mine.txt").exists());
        assert!(repo.path().join("mine.txt").exists());
        let status = run.status_message.unwrap();
        assert!(
            status.contains("started from origin's latest") && !status.contains("copied"),
            "{status}"
        );
    }

    /// The create dialog's warning reads what dux last fetched, never origin: it is there
    /// only for a pulling create in a diverged project with something to copy.
    #[test]
    fn the_copy_start_warning_needs_a_pull_a_divergence_and_a_change_to_copy() {
        let repo = init_test_repo();
        let bare = diverge_from_origin(repo.path());
        drop(bare);
        assert_eq!(copy_start_warning(repo.path(), "main"), None);

        std::fs::write(repo.path().join("mine.txt"), "uncommitted\n").unwrap();
        let warning = copy_start_warning(repo.path(), "main")
            .expect("a diverged project with a change warns")
            .plain();
        assert_eq!(
            warning,
            "The agent will start from the local \"main\", behind origin, so that the uncommitted changes in the project checkout can be copied into it: \"main\" has 1 commit that origin lacks and origin has 2 commits that \"main\" lacks. Untick the box to start it from origin's latest instead."
        );

        let level = init_test_repo();
        std::fs::write(level.path().join("mine.txt"), "uncommitted\n").unwrap();
        assert_eq!(copy_start_warning(level.path(), "main"), None);
    }

    /// A failure nobody is told about is one line in dux.log that carries what git
    /// said, written whether or not its level is switched on.
    #[test]
    fn a_copy_start_warning_git_cannot_read_logs_what_git_said_once() {
        let repo = init_test_repo();
        let _bare = diverge_from_origin(repo.path());
        std::fs::write(repo.path().join(".git/index"), "not an index").unwrap();

        let (warning, lines) =
            crate::logger::capture_for_test(|| copy_start_warning(repo.path(), "main"));

        assert_eq!(warning, None);
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("index file smaller"), "{}", lines[0]);
    }

    /// An attach starts at the existing branch, so a diverged leading branch is not
    /// where the agent started and the notice is not said.
    #[test]
    fn attaching_to_a_branch_never_claims_a_start_from_origins_latest() {
        let repo = init_test_repo();
        create_branch(repo.path(), "already-here");
        let _bare = diverge_from_origin(repo.path());

        let run = drive_create_job_run(
            repo.path(),
            CreateAgentRequest::NewProject {
                project: test_project(repo.path()),
                custom_name: Some("already-here".to_string()),
                use_existing_branch: true,
                pull_before_create: true,
                copy_uncommitted_changes: false,
                cloned: None,
            },
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let status = run.status_message.unwrap();
        assert!(
            status.starts_with("Attached to ")
                && !status.contains("origin's latest")
                && !status.contains("origin lacks"),
            "{status}"
        );
    }

    /// The pull's fast-forward is blocked by an uncommitted edit: the create goes on from the
    /// local branch and says so in a sentence, with git's own lines left to dux.log.
    #[test]
    fn a_blocked_fast_forward_before_a_create_says_it_in_a_sentence() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("shared.txt"), "base\n").unwrap();
        git_in(repo.path(), &["add", "shared.txt"]);
        git_in(repo.path(), &["commit", "-m", "base"]);
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        let behind = git_stdout(repo.path(), &["rev-parse", "HEAD"]);
        std::fs::write(repo.path().join("shared.txt"), "origin's\n").unwrap();
        git_in(repo.path(), &["commit", "-am", "origin edits shared"]);
        git_in(repo.path(), &["push", "origin", "main"]);
        git_in(repo.path(), &["reset", "--hard", "--quiet", &behind]);
        std::fs::write(repo.path().join("shared.txt"), "mine\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(git_stdout(&worktree, &["rev-parse", "HEAD"]), behind);
        let status = run.status_message.unwrap();
        assert!(
            status.contains(
                "Warning: could not bring \"main\" up to date with origin, so the agent starts from the local branch as it is."
            ),
            "{status}"
        );
        assert!(
            !status.contains('\n')
                && !status.contains("overwritten")
                && !status.contains("Aborting")
                && !status.contains("error:"),
            "git's own text stays in dux.log: {status}"
        );
    }

    /// An origin that fetches only some branches gives the same unpushed answer as a default
    /// one: the commits the agent starts from are origin's, so none are its to push.
    #[test]
    fn a_diverged_start_counts_no_unpushed_work_when_origin_fetches_only_other_branches() {
        let repo = init_test_repo();
        let _bare = diverge_from_origin(repo.path());
        git_in(
            repo.path(),
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/other:refs/remotes/origin/other",
            ],
        );
        git_in(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
        );

        assert!(run.failure.is_none(), "{:?}", run.failure);
        let worktree = PathBuf::from(run.session.unwrap().directory());
        let branch = git_stdout(&worktree, &["symbolic-ref", "--short", "HEAD"]);
        let unpushed = crate::git::unpushed_commit_count(repo.path(), &[branch.as_str()]).unwrap();
        assert_eq!(unpushed.count, 0);
    }

    #[test]
    fn the_diverged_notice_counts_one_commit_in_the_singular() {
        let notice = diverged_start_notice(
            "main",
            &git::Divergence {
                origin_tip: "0".repeat(40),
                local_only: 1,
                origin_only: 12,
            },
        )
        .to_string();
        assert!(
            notice.contains("has 1 commit that origin lacks and origin has 12 commits that"),
            "{notice}"
        );
    }

    /// Only the branch is a chip; the counts are plain words.
    #[test]
    fn the_diverged_notice_draws_only_the_branch_as_a_chip() {
        let notice = diverged_start_notice(
            "main",
            &git::Divergence {
                origin_tip: "0".repeat(40),
                local_only: 3,
                origin_only: 12,
            },
        );
        let chips: Vec<&str> = notice
            .segments()
            .expect("the notice is built from segments")
            .iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(chips, ["main", "main", "main"]);
    }

    /// Each kind of refusal gets the sentence that is true for it, with the branch and the
    /// checkout as names.
    #[test]
    fn a_refused_pull_note_says_what_is_true_for_each_kind_of_refusal() {
        use crate::destructive::Blocker;
        let repo = Path::new("/srv/work/app");
        let cases = [
            (
                Blocker::Occupied,
                "Warning: dux did not pull \"main\" from origin, because a running agent, terminal or other program works in a path in /srv/work/app that the update would remove or replace, so the agent starts from the local branch as it is. Stop what runs there, then pull the project yourself; the path in the way is in dux.log.",
            ),
            (
                Blocker::Nested,
                "Warning: dux did not pull \"main\" from origin, because a nested worktree or another project's repository stands in a path in /srv/work/app that the update would remove or replace, so the agent starts from the local branch as it is. Delete that agent or remove that project from dux, or move the folder out of the checkout, then pull the project yourself; the path in the way is in dux.log.",
            ),
            (
                Blocker::Claimed,
                "Warning: dux did not pull \"main\" from origin, because another dux operation is working in a path in /srv/work/app that the update would remove or replace, so the agent starts from the local branch as it is. Wait for that operation to finish, then pull the project yourself; the path in the way is in dux.log.",
            ),
            (
                Blocker::Starting,
                "Warning: dux did not pull \"main\" from origin, because dux was still starting something in /srv/work/app that the update would remove or replace, so the agent was created from the local branch as it is. Pull the project yourself in a moment; the details are in dux.log.",
            ),
            (
                Blocker::Standalone,
                "Warning: dux did not pull \"main\" from origin, because a standalone agent's folder stands in a path in /srv/work/app that the update would remove or replace, so the agent starts from the local branch as it is. Delete that agent or move its folder out of the checkout, then pull the project yourself; the path in the way is in dux.log.",
            ),
            (
                Blocker::Unreadable,
                "Warning: dux did not pull \"main\" from origin, because it could not tell what is in a path in /srv/work/app that the update would remove or replace, so the agent starts from the local branch as it is. Pull the project yourself once that is settled; the details are in dux.log.",
            ),
            (
                Blocker::PersonsWorktree,
                "Warning: dux did not pull \"main\" from origin, because a worktree you made stands in a path in /srv/work/app that the update would remove or replace, so the agent starts from the local branch as it is. Move that worktree out of the checkout with git worktree move, or remove it with git worktree remove, then pull the project yourself; the path in the way is in dux.log.",
            ),
        ];
        for (blocker, sentence) in cases {
            let note = refused_pull_note(blocker, "main", repo);
            assert_eq!(note.message(), sentence, "{blocker:?}");
            let chips: Vec<&str> = note
                .segments()
                .expect("the note is built from segments")
                .iter()
                .filter_map(|segment| match segment {
                    crate::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                    crate::prose::ProseSegment::Text(_) => None,
                })
                .collect();
            let commands: &[&str] = match blocker {
                Blocker::PersonsWorktree => &["git worktree move", "git worktree remove"],
                _ => &[],
            };
            assert_eq!(
                chips,
                [&["main", "/srv/work/app"][..], commands].concat(),
                "{blocker:?}"
            );
        }
    }

    /// The pull before a create refuses to let git delete another project's repository
    /// standing where the incoming commit tracks a file; the create still goes ahead and says so.
    #[test]
    fn a_refused_pre_create_pull_still_creates_from_the_current_head() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join(".gitignore"), "vendor/\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "ignore vendor"]);
        let before = crate::git::head_commit(repo.path()).unwrap();
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        let staging = tempfile::tempdir().unwrap();
        git_in(
            staging.path(),
            &["clone", bare.path().to_str().unwrap(), "."],
        );
        git_in(staging.path(), &["config", "user.name", "test"]);
        git_in(staging.path(), &["config", "user.email", "t@t"]);
        std::fs::write(staging.path().join("vendor"), "a file now\n").unwrap();
        git_in(staging.path(), &["add", "-f", "vendor"]);
        git_in(staging.path(), &["commit", "-m", "vendor is a file"]);
        git_in(staging.path(), &["push", "origin", "main"]);
        // Another project's repository, with history, in the ignored folder.
        let other = repo.path().join("vendor").join("lib");
        std::fs::create_dir_all(&other).unwrap();
        git_in(&other, &["init", "-q", "-b", "main"]);
        std::fs::write(other.join("notes.txt"), "irreplaceable\n").unwrap();
        git_in(&other, &["add", "-A"]);
        git_in(
            &other,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-m",
                "mine",
            ],
        );
        let db = tempfile::tempdir().unwrap();
        let registries = CreateJobRegistries {
            moves: crate::checkout_move::CheckoutMoveGuard::new(
                crate::process_sessions::AgentProcessRegistry::default(),
                db.path().join("sessions.sqlite3"),
                crate::worktree_ops::WorktreeOps::default(),
                Vec::new(),
                vec![("other".to_string(), other.to_string_lossy().into_owned())],
                Vec::new(),
            ),
            ..Default::default()
        };

        let run = drive_create_job_run_with(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::LeaveInProject,
            ),
            |_| {},
            registries,
        );

        assert!(
            run.failure.is_none(),
            "a refused pull must not fail the create: {:?}",
            run.failure
        );
        assert!(
            other.join(".git").exists(),
            "the other project's repository is kept"
        );
        assert_eq!(
            crate::git::head_commit(repo.path()).unwrap(),
            before,
            "the checkout did not move"
        );
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert!(
            !worktree.join("vendor").is_file(),
            "the agent starts from the old HEAD"
        );
        let status = run.status_message.unwrap();
        let checkout = crate::home_path::shorten_home(repo.path());
        let sentence = format!(
            "Warning: dux did not pull \"main\" from origin, because a nested worktree or another project's repository stands in a path in {checkout} that the update would remove or replace, so the agent starts from the local branch as it is. Delete that agent or remove that project from dux, or move the folder out of the checkout, then pull the project yourself; the path in the way is in dux.log."
        );
        assert!(
            status.contains(&sentence),
            "the create says in one sentence that the pull was refused and what to do: {status}"
        );
        assert!(
            !status.contains("dux did not pull: ") && !status.contains("Nothing in"),
            "dux's refusal text is not pasted into the status: {status}"
        );
    }

    /// A dirty checkout does not block the pull, and git itself fast-forwards
    /// when nothing conflicts.
    #[test]
    fn fresh_agent_creation_survives_dirty_checkout_and_still_pulls() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "base"]);

        // A bare origin one commit ahead on an unrelated file.
        let bare = tempfile::tempdir().unwrap();
        git_in(bare.path(), &["init", "--bare", "-b", "main"]);
        git_in(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_in(repo.path(), &["push", "origin", "main"]);
        let staging = tempfile::tempdir().unwrap();
        git_in(
            staging.path(),
            &["clone", bare.path().to_str().unwrap(), "."],
        );
        git_in(staging.path(), &["config", "user.name", "test"]);
        git_in(staging.path(), &["config", "user.email", "t@t"]);
        std::fs::write(staging.path().join("upstream.txt"), "ahead\n").unwrap();
        git_in(staging.path(), &["add", "-A"]);
        git_in(staging.path(), &["commit", "-m", "upstream"]);
        git_in(staging.path(), &["push", "origin", "main"]);

        // A tracked local edit, to prove a dirty checkout does not block the pull.
        std::fs::write(repo.path().join("tracked.txt"), "dirty\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::CopyIntoAgent,
            ),
        );
        assert!(
            run.failure.is_none(),
            "a dirty checkout must not block creation: {:?}",
            run.failure
        );
        let session = run.session.unwrap();
        let worktree = PathBuf::from(session.directory());
        assert!(
            worktree.join("upstream.txt").exists(),
            "the pull must have fast-forwarded"
        );
        assert_eq!(
            std::fs::read_to_string(worktree.join("tracked.txt")).unwrap(),
            "dirty\n",
            "the local edit still travels"
        );
    }

    /// The local-only case: no origin means a log-only pull skip, with no warning,
    /// and the copy still runs.
    #[test]
    fn fresh_agent_skips_pull_without_origin_and_still_copies() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();

        let run = drive_create_job_run(
            repo.path(),
            new_project_request(
                repo.path(),
                PreCreatePull::PullFirst,
                UncommittedCopy::CopyIntoAgent,
            ),
        );
        assert!(run.failure.is_none());
        let session = run.session.unwrap();
        let worktree = PathBuf::from(session.directory());
        assert_eq!(
            std::fs::read_to_string(worktree.join("note.txt")).unwrap(),
            "untracked\n"
        );
        let status = run.status_message.unwrap();
        assert!(
            !status.contains("Warning"),
            "a missing origin is steady state, not a warning: {status}"
        );
    }

    /// Attaching to an existing branch copies when the checkout and the branch are on
    /// the same commit, and skips with a note when they are not.
    #[test]
    fn attach_existing_branch_copies_when_heads_match_and_skips_when_not() {
        // Same tip: the dirt travels.
        let repo = init_test_repo();
        create_branch(repo.path(), "same-tip");
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();
        let request = CreateAgentRequest::NewProject {
            project: test_project(repo.path()),
            custom_name: Some("same-tip".to_string()),
            use_existing_branch: true,
            pull_before_create: false,
            copy_uncommitted_changes: true,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(run.failure.is_none());
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert_eq!(
            std::fs::read_to_string(worktree.join("note.txt")).unwrap(),
            "untracked\n"
        );

        // Different tip: skipped with a visible note.
        let repo = init_test_repo();
        create_branch(repo.path(), "other-tip");
        git_in(repo.path(), &["commit", "--allow-empty", "-m", "advance"]);
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();
        let request = CreateAgentRequest::NewProject {
            project: test_project(repo.path()),
            custom_name: Some("other-tip".to_string()),
            use_existing_branch: true,
            pull_before_create: false,
            copy_uncommitted_changes: true,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(run.failure.is_none());
        let worktree = PathBuf::from(run.session.unwrap().directory());
        assert!(!worktree.join("note.txt").exists());
        let status = run.status_message.unwrap();
        assert!(
            status.contains("were not copied"),
            "the skip must be visible: {status}"
        );
    }

    /// Gitignored files do not travel on forks.
    #[test]
    fn fork_copy_excludes_gitignored_files() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join(".gitignore"), "*.log\n").unwrap();
        git_in(repo.path(), &["add", "-A"]);
        git_in(repo.path(), &["commit", "-m", "gitignore"]);
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();
        std::fs::write(repo.path().join("junk.log"), "ignored\n").unwrap();

        let source = fork_source_session(repo.path());
        let request = CreateAgentRequest::ForkSession {
            project: test_project(repo.path()),
            source_session: Box::new(source),
            source_label: "src agent".to_string(),
            custom_name: Some("forked-agent".to_string()),
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(
            run.failure.is_none(),
            "the fork must succeed: {:?}",
            run.failure
        );
        let worktree = PathBuf::from(run.session.as_ref().unwrap().directory());
        assert_eq!(
            std::fs::read_to_string(worktree.join("note.txt")).unwrap(),
            "untracked\n"
        );
        assert!(!worktree.join("junk.log").exists());
    }

    /// Ordering: the copy runs AFTER the provider availability check, so an
    /// unavailable provider fails before any copy progress is reported.
    #[test]
    fn provider_failure_after_worktree_creation_does_not_report_copied_then_discard() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("note.txt"), "untracked\n").unwrap();
        let mut project = test_project(repo.path());
        project.default_provider = ProviderKind::new("definitely-not-a-real-command-dux");
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("copy-target".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: true,
            cloned: None,
        };
        let run = drive_create_job_run(repo.path(), request);
        assert!(
            run.failure.is_some(),
            "the unavailable provider must fail the job"
        );
        assert!(
            !run.progress
                .iter()
                .any(|message| message.contains("Copying uncommitted")),
            "no copy progress may be reported before the provider check: {:?}",
            run.progress
        );
    }

    /// A create whose startup command left a job running and whose provider then fails
    /// rolls its worktree back through the removal pipeline, ending the job before the folder goes.
    #[test]
    fn a_failed_create_does_not_remove_its_worktree_from_under_its_startup_job() {
        let (mut engine, engine_dir) = crate::engine::test_support::test_engine();
        let repo = init_test_repo();
        let pidfile = engine_dir.path().join("job.pid");
        let mut project = test_project(repo.path());
        // A provider that is installed but cannot be exec'd (ENOEXEC), so the provider
        // check passes and the PTY spawn fails after the startup command.
        let broken = engine_dir.path().join("broken-provider");
        std::fs::write(&broken, b"\x7fnot-an-elf\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        engine.config.providers.commands.insert(
            "broken".to_string(),
            crate::config::ProviderCommandConfig {
                command: broken.to_str().unwrap().to_string(),
                ..Default::default()
            },
        );
        project.default_provider = ProviderKind::new("broken");
        project.startup_command = Some(format!(
            "sleep 300 >/dev/null 2>&1 & echo $! > '{}'",
            pidfile.display()
        ));
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: Some("doomed".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let reactions = drive_create_through_engine(&mut engine, request);
        let failed = create_final(&reactions);
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("the startup command ran")
            .trim()
            .parse()
            .unwrap();
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
        if let Some(p) = rustix::process::Pid::from_raw(pid) {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
        }
        // The rollback went through the removal pipeline: the job was ended
        // first, then the worktree went.
        let worktree = engine_dir
            .path()
            .join("worktrees")
            .join("repo")
            .join("doomed");
        assert!(cwd.is_none(), "the startup command's job was ended first");
        assert!(
            worktree.parent().unwrap().exists(),
            "{}",
            worktree.display()
        );
        assert!(
            !worktree.exists(),
            "the failed create's worktree was rolled back"
        );
        // Either the rollback ended the job before removing the worktree, or it kept
        // the worktree for it; never the job running in a folder that was deleted.
        if let Some(cwd) = cwd {
            assert!(
                !cwd.to_string_lossy().ends_with(" (deleted)"),
                "the failed create removed its worktree from under the startup command's job \
                 (pid {pid}, cwd now {}); create final: {}",
                cwd.display(),
                failed.message
            );
        }
    }
}

#[cfg(test)]
mod undo_new_worktree_tests {
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// Undoing the worktree a pull-request create just made keeps it while a
    /// worktree has been made inside it since, and removes it, its branch
    /// kept, once there is none.
    #[test]
    fn the_undo_of_a_new_worktree_keeps_it_while_a_worktree_is_inside() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let new = tmp.path().join("worktrees/pr-7");
        git(
            &repo,
            &["worktree", "add", "-b", "pr-7", new.to_str().unwrap()],
        );
        let inner = new.join("mine");
        git(
            &repo,
            &["worktree", "add", "-b", "mine", inner.to_str().unwrap()],
        );
        std::fs::write(inner.join("work.txt"), "mine").unwrap();

        let kept = super::undo_new_worktree(&repo, &new).expect_err("it is kept");
        assert!(format!("{kept:#}").contains("is inside it"), "{kept:#}");
        assert!(inner.join("work.txt").is_file());

        git(
            &repo,
            &["worktree", "remove", "--force", inner.to_str().unwrap()],
        );
        super::undo_new_worktree(&repo, &new).expect("removed once nothing is inside");
        assert!(!new.exists());
    }
}

#[cfg(test)]
mod busy_branch_tests {
    use std::path::PathBuf;

    use super::*;

    /// A branch a worktree whose folder is gone still reserves is freed by the command that
    /// clears that worktree alone, its path quoted for a shell, never by a prune of every
    /// worktree whose folder is not there at that moment.
    #[test]
    fn a_branch_held_by_a_worktree_whose_folder_is_gone_names_the_one_worktree_step() {
        let holder = git::BranchHolder {
            worktree: git::GitWorktree {
                path: PathBuf::from("/nowhere/my trees/feat"),
                ..git::GitWorktree::default()
            },
            is_project_folder: false,
        };

        let said = FreshCopy::busy_clause(&holder).message().to_string();

        assert!(
            said.contains("git worktree remove '/nowhere/my trees/feat'"),
            "{said}"
        );
        assert!(!said.contains("prune"), "{said}");
    }
}

#[cfg(test)]
mod persons_worktree_rollback_tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A repository with a worktree the person added by hand inside dux's own
    /// worktree folder, on a branch of its own, with work not committed.
    fn persons_worktree(root: &Path) -> (PathBuf, PathBuf, String) {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "user.email", "t@t"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "init"]);
        let worktree = root.join("worktrees").join("repo").join("mine");
        git(
            &repo,
            &["worktree", "add", "-b", "mine", &worktree.to_string_lossy()],
        );
        std::fs::write(worktree.join("notes.txt"), "my own work\n").unwrap();
        let tip = git(&repo, &["rev-parse", "--verify", "refs/heads/mine"]);
        (repo, std::fs::canonicalize(&worktree).unwrap(), tip)
    }

    fn assert_untouched(repo: &Path, worktree: &Path, tip: &str) {
        assert_eq!(
            std::fs::read_to_string(worktree.join("notes.txt"))
                .ok()
                .as_deref(),
            Some("my own work\n")
        );
        assert!(worktree.join("README.md").is_file());
        let listed = git(repo, &["worktree", "list", "--porcelain"]);
        assert!(
            listed
                .lines()
                .any(|line| line == format!("worktree {}", worktree.display())),
            "{listed}"
        );
        assert_eq!(
            git(repo, &["rev-parse", "--verify", "refs/heads/mine"]),
            tip
        );
    }

    /// A create that fails after planning takes back only what it made: an
    /// agent in a worktree the person made leaves the worktree, its files, its
    /// registration and its branch as they were, even when the failed launch
    /// claims the create made the worktree.
    #[test]
    fn a_failed_create_leaves_the_persons_worktree_untouched() {
        let root = tempfile::tempdir().unwrap();
        let (repo, worktree, tip) = persons_worktree(root.path());
        let session = new_agent_session(
            crate::model::ProviderKind::new("ghost"),
            AgentWorkspace::External(crate::model::ExternalWorkspace {
                project_id: "p1".to_string(),
                project_path: Some(repo.to_string_lossy().into_owned()),
                source_branch: "main".to_string(),
                branch_name: "mine".to_string(),
                initial_branch: "mine".to_string(),
                worktree_path: worktree.to_string_lossy().into_owned(),
            }),
            Some("otter".to_string()),
            Vec::new(),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let db_path = root.path().join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db_path).expect("session store"));
        let rollback = Rollback {
            moved_forward: None,
            registries: CreateJobRegistries {
                processes: crate::process_sessions::AgentProcessRegistry::default(),
                worktrees: crate::worktree_ops::WorktreeOps::default(),
                moves: crate::checkout_move::CheckoutMoveGuard::default(),
            },
            create_key: "create-1".to_string(),
            grace: std::time::Duration::ZERO,
            wait: std::time::Duration::from_secs(1),
            worker_tx: tx,
            db_path,
            record: None,
        };

        rollback_managed_create(
            &repo,
            &session,
            WorktreeOwnership::CreatedByThisJob,
            &rollback,
        );
        let request = AgentLaunchRequest {
            tab_id: session.slot_tab_id().to_owned(),
            provider: session.provider.clone(),
            replaced_missing_provider: None,
            resume: false,
            plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
            session,
            provider_config: crate::config::ProviderCommandConfig::default(),
            env: Vec::new(),
            project_env: None,
            identity: crate::term_identity::TerminalIdentity::default(),
            agent_environment: crate::agent_environment::AgentEnvironment::default(),
            pty_size: (24, 80),
            scrollback_lines: 100,
            kind: AgentLaunchKind::Create {
                status_message: "made".into(),
                status_warns: false,
                status_notes: None,
                pull_request_pin: None,
                repo_path: repo.to_string_lossy().into_owned(),
                owns_worktree: true,
                startup_result: None,
                status_op_id: "op".to_string(),
                birth_identity: None,
            },
            wants_fullscreen: false,
            status_quiet: crate::statusline::QuietSurfaces::LOUD,
        };
        let _ = roll_back_failed_create(&request, Some(&rollback), "failed".into());

        let reported: Vec<String> = rx.try_iter().map(|event| format!("{event:?}")).collect();
        assert!(reported.is_empty(), "{reported:?}");
        assert_untouched(&repo, &worktree, &tip);
    }
}
