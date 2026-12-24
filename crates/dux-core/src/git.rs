//! The git commands dux runs: worktrees, branches, status, diffs, pushes and
//! pulls, each shelled out in a form immune to the user's own git configuration.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow};
use percent_encoding::percent_decode_str;
use url::Url;

use crate::logger;
use crate::model::{ChangedFile, ProjectBranchStatus};
use crate::worker::BranchWarningKind;

#[cfg(test)]
pub(crate) mod askpass_fixtures;
mod clone;
#[cfg(test)]
pub(crate) mod failure_status_tests;
mod folding;
pub(crate) mod listing_child;
pub use clone::{CloneError, CloneProcesses, StartedBy, clone_repository};
pub(crate) use clone::{
    SignInRefused, clone_repository_with_env, remote_default_branch_from_remote,
};
pub use folding::{
    ChangesSide, FolderAction, UntrackedDirectoryKind, changed_dir_children, nothing_in_folder,
    nothing_in_folder_prose, rows_answering, untracked_directory_kind,
};

/// Run `read` as a folder expansion: a git child of it stopped at its deadline
/// says only that it was stopped, because no change was waiting on it.
pub fn as_folder_read<T>(read: impl FnOnce() -> T) -> T {
    listing_child::with_purpose(listing_child::Purpose::Neutral, read)
}

/// The git program, started with a check: no thread that asks no folder
/// anything (see [`crate::folder_wait::ask_nothing`]) may. Some modules that
/// run git start it themselves, without this check.
pub(crate) fn git_program() -> Command {
    crate::folder_wait::may_reach_disk("git");
    Command::new("git")
}

/// When the git reads through [`read_output`] on a thread must have answered,
/// and the limit that set it, which a failure names.
#[derive(Clone, Copy, Debug)]
struct ReadDeadline {
    at: std::time::Instant,
    limit: std::time::Duration,
}

thread_local! {
    /// The deadline the marks from [`reads_limited_to`] on this thread set.
    static READ_DEADLINE: std::cell::Cell<Option<ReadDeadline>> =
        const { std::cell::Cell::new(None) };
}

/// While the returned mark lives, the git reads on this thread that go through
/// [`read_output`] must all have answered within `limit` from now, in all: one
/// still running then is stopped, and none starts after it, each failing with
/// [`did_not_finish_looking`], so work that must answer cannot hang on git
/// without end. A mark taken while another lives keeps the earlier deadline.
#[must_use = "the reads are limited only while the mark lives"]
pub(crate) fn reads_limited_to(limit: std::time::Duration) -> ReadLimit {
    let asked = ReadDeadline {
        at: std::time::Instant::now() + limit,
        limit,
    };
    let before = READ_DEADLINE.get();
    let deadline = match before {
        Some(outer) if outer.at <= asked.at => outer,
        _ => asked,
    };
    READ_DEADLINE.set(Some(deadline));
    ReadLimit {
        before,
        _thread: std::marker::PhantomData,
    }
}

/// How long the git reads on this thread have left under the mark of
/// [`reads_limited_to`], or `None` when no mark lives.
pub(crate) fn read_time_left() -> Option<std::time::Duration> {
    READ_DEADLINE.get().map(|deadline| {
        deadline
            .at
            .saturating_duration_since(std::time::Instant::now())
    })
}

/// The mark [`reads_limited_to`] returns; dropping it puts back the deadline
/// that was before it.
#[derive(Debug)]
pub(crate) struct ReadLimit {
    before: Option<ReadDeadline>,
    // The deadline is the thread's, so it cannot be dropped on another one.
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for ReadLimit {
    fn drop(&mut self) {
        READ_DEADLINE.set(self.before);
    }
}

/// Why a git read under the mark of [`reads_limited_to`] failed when the
/// mark's `limit` ran out: true whatever took the time, the read itself or
/// what the thread did before it, such as walking a slow disk.
pub(crate) fn did_not_finish_looking(limit: std::time::Duration) -> String {
    format!(
        "dux did not finish looking within {} seconds",
        limit.as_secs()
    )
}

/// Run the git read `command` and answer what it printed, stopped at the
/// deadline [`reads_limited_to`] set on this thread, if any.
///
/// # Errors
///
/// Fails when git cannot be run, or does not answer by the deadline.
pub(crate) fn read_output(command: &mut Command) -> Result<std::process::Output> {
    let Some(deadline) = READ_DEADLINE.get() else {
        return command
            .output()
            .map_err(|err| anyhow!("git could not be run: {err}"));
    };
    let left = deadline
        .at
        .saturating_duration_since(std::time::Instant::now());
    let outcome = if left.is_zero() {
        crate::bounded_command::CommandOutcome::TimedOut
    } else {
        crate::bounded_command::run_with_timeout(
            command,
            crate::bounded_command::ChildGroup::New,
            left,
            crate::bounded_command::DEFAULT_READER_DRAIN,
            "git",
        )
    };
    match outcome {
        crate::bounded_command::CommandOutcome::Completed(output) => Ok(output),
        crate::bounded_command::CommandOutcome::TimedOut => {
            let mut args = command.get_args();
            let folder = args
                .by_ref()
                .find(|arg| *arg == "-C")
                .and_then(|_| args.next())
                .map_or_default(PathBuf::from);
            let lead = if left.is_zero() {
                "git was not run, as the time to look had run out"
            } else {
                "git did not answer in time"
            };
            Err(crate::command_output::CommandFailed::new(
                lead,
                folder,
                &did_not_finish_looking(deadline.limit),
            )
            .into())
        }
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => {
            Err(anyhow!("git could not be run: {err}"))
        }
    }
}

/// One entry of `git worktree list`: a working tree and what it has checked out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitWorktree {
    /// The worktree's path.
    pub path: PathBuf,
    /// The commit its HEAD points at, when git reported one.
    pub head: Option<String>,
    /// The branch it has checked out, or `None` when HEAD is detached.
    pub branch_name: Option<String>,
    /// Whether HEAD is detached.
    pub detached: bool,
    /// Which of the repository's entries it is.
    pub role: WorktreeRole,
    /// `git worktree lock` keeps git from pruning, moving or removing it.
    pub locked: bool,
    /// git would prune it: its folder is gone.
    pub prunable: bool,
}

/// Which of a repository's entries in `git worktree list` a worktree is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorktreeRole {
    /// The main working tree: the entry git lists first.
    Main,
    /// A worktree added with `git worktree add`.
    #[default]
    Linked,
    /// A bare repository's own entry, which git lists first and which has no
    /// working tree.
    Bare,
}

impl GitWorktree {
    /// The branch name, or `detached` and a short commit id when HEAD is detached.
    pub fn label(&self) -> String {
        if let Some(branch_name) = &self.branch_name {
            return branch_name.clone();
        }
        if let Some(head) = &self.head {
            let short = head.chars().take(7).collect::<String>();
            return format!("detached {short}");
        }
        "detached HEAD".to_string()
    }
}

/// Where a branch was found when checking for its existence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchLocation {
    /// The branch exists as a local `refs/heads/` ref.
    Local,
    /// The branch exists only as a remote tracking ref (`refs/remotes/origin/`).
    Remote,
}

/// Whether creating an agent named `name` starts a genuinely fresh branch or
/// attaches to an existing branch's history, which needs consent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateAgentBranchPlan {
    /// No branch of that name exists (local or remote): a new branch is created.
    Fresh,
    /// A branch of that name already exists; attaching would adopt its history.
    ExistingBranch {
        /// Where the existing branch lives.
        location: BranchLocation,
    },
}

/// Inspect whether creating an agent named `name` would attach to an existing
/// branch. Blocking, so callers run it off the UI thread.
pub fn create_agent_branch_preflight(repo_path: &Path, name: &str) -> CreateAgentBranchPlan {
    match branch_exists(repo_path, name) {
        Some(location) => CreateAgentBranchPlan::ExistingBranch { location },
        None => CreateAgentBranchPlan::Fresh,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffStat {
    Text(usize, usize),
    Binary,
}

struct StatusEntry {
    index_status: char,
    worktree_status: char,
    path: String,
    /// Where a rename or copy came from, as git reports it in the record that
    /// follows. None for every other kind of change.
    renamed_from: Option<String>,
}

const NULL_DEVICE: &str = "/dev/null";

/// How much of a file git looks at before deciding it is binary
/// (`buffer_is_binary`'s `FIRST_FEW_BYTES`), matched so dux and git agree.
const BINARY_SNIFF_BYTES: usize = 8000;

/// How many untracked files one changed-files sweep counts lines for; every one
/// costs a read, and a worktree can hold a hundred thousand of them.
///
/// Past this many, untracked rows are still listed in full with their status,
/// but carry no line counts, rendering as an empty file does, and stay out of
/// the panel's totals.
pub(crate) const UNTRACKED_STATS_MAX_FILES: usize = 2000;

/// `git symbolic-ref --quiet HEAD`, the full ref; callers derive the name with
/// [`branch_name_from_head_ref`], because `--short` misnames a tag of that name.
fn symbolic_head(repo_path: &Path) -> Result<std::process::Output> {
    read_output(
        git_program()
            .args([
                "-C",
                repo_path.to_string_lossy().as_ref(),
                "symbolic-ref",
                "--quiet",
                "HEAD",
            ])
            .stdin(Stdio::null()),
    )
    .with_context(|| format!("failed to inspect {}", repo_path.display()))
}

/// The branch name in a full `refs/heads/` ref, whole when HEAD points elsewhere
/// so it cannot pass for a branch; only the line end comes off, never whitespace.
fn branch_name_from_head_ref(stdout: &[u8]) -> String {
    let full = stdout_without_line_ends(stdout);
    match full.strip_prefix("refs/heads/") {
        Some(name) => name.to_string(),
        None => full,
    }
}

/// The branch the checkout at `repo_path` is on; an `Err` for a detached HEAD
/// as for any failure.
///
/// # Errors
///
/// Fails when git cannot be run, the path is not a repository, or HEAD is detached.
pub fn current_branch(repo_path: &Path) -> Result<String> {
    let output = symbolic_head(repo_path)?;
    if !output.status.success() {
        return Err(git_failed(
            format!("git symbolic-ref failed for {}", repo_path.display()),
            repo_path,
            &output.stderr,
        ));
    }
    Ok(branch_name_from_head_ref(&output.stdout))
}

/// Like [`current_branch`], but `Ok(None)` for a detached HEAD (`symbolic-ref`
/// exits 1, silenced by `--quiet`) and `Err` for any real failure.
///
/// # Errors
///
/// Fails when git cannot be run or the path is not a repository.
pub fn current_branch_opt(repo_path: &Path) -> Result<Option<String>> {
    let output = symbolic_head(repo_path)?;
    if output.status.success() {
        return Ok(Some(branch_name_from_head_ref(&output.stdout)));
    }
    // Exit code 1 = "ref is not a symbolic ref" (detached HEAD). Anything else
    // (128 = not a repo / fatal) is a real error. `--quiet` silenced stderr for
    // the detached case only.
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    Err(git_failed(
        format!("git symbolic-ref failed for {}", repo_path.display()),
        repo_path,
        &output.stderr,
    ))
}

/// The default branch name for the `origin` remote from
/// `refs/remotes/origin/HEAD`, or `None` when that ref is absent (a repo made by
/// `git init` plus a manual remote), which callers read as "unknown".
pub(crate) fn remote_default_branch(repo_path: &Path) -> Option<String> {
    let output = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let full_ref = stdout_without_line_ends(&output.stdout);
    // e.g. "refs/remotes/origin/main" → "main"
    full_ref
        .strip_prefix("refs/remotes/origin/")
        .map(std::string::ToString::to_string)
}

/// [`remote_default_branch`] for a check that must tell an absent
/// `origin/HEAD` (`Ok(None)`) from a git that could not read it. Like it, this
/// names the branch `origin/HEAD` points at even when that branch is gone.
///
/// # Errors
///
/// When git cannot be run or fails, with git's own words.
pub(crate) fn remote_default_branch_checked(repo_path: &Path) -> Result<Option<String>> {
    let output = git_program()
        .arg("-C")
        .arg(repo_path)
        .args(["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
        .stdin(Stdio::null())
        .output()
        .context("dux could not run git")?;
    // `--quiet` turns an absent or non-symbolic ref into a silent exit 1.
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(git_failed(
            "git symbolic-ref failed",
            repo_path,
            &output.stderr,
        ));
    }
    Ok(stdout_without_line_ends(&output.stdout)
        .strip_prefix("refs/remotes/origin/")
        .map(std::string::ToString::to_string))
}

/// Classifies a checked-out branch against `origin/HEAD`: `Known` when the
/// default differs, `Heuristic` when it is unknown and the branch is not main/master.
pub fn branch_warning_kind(path: &Path, branch: &str) -> Option<BranchWarningKind> {
    match remote_default_branch(path) {
        Some(default) if default != branch => Some(BranchWarningKind::Known {
            default_branch: default,
        }),
        None if branch != "main" && branch != "master" => Some(BranchWarningKind::Heuristic),
        Some(_) | None => None,
    }
}

pub(crate) fn branch_status_from_warning(
    warning_kind: Option<&BranchWarningKind>,
) -> ProjectBranchStatus {
    match warning_kind {
        Some(_) => ProjectBranchStatus::NotLeading,
        None => ProjectBranchStatus::Leading,
    }
}

/// Whether git finds a repository at or above `path` (`git rev-parse --git-dir` succeeds);
/// deliberately loose, a bare repository or a `.git` directory included.
pub fn is_git_repo(path: &Path) -> bool {
    git_program()
        .args([
            "-C",
            path.to_string_lossy().as_ref(),
            "rev-parse",
            "--git-dir",
        ])
        .output()
        .is_ok_and(|out| out.status.success())
}

/// [`is_git_repo`] for a check that must tell a look that found no repository
/// from a look git could not make.
///
/// # Errors
///
/// When git cannot be run, or stops for any reason other than finding no
/// repository (the folder unreadable, for one), with git's own words.
pub fn probe_git_repo(path: &Path) -> Result<bool> {
    let out = git_program()
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--git-dir"])
        // git's wording is matched below, so it must not be translated.
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .context("dux could not run git")?;
    if out.status.success() {
        return Ok(true);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if found_no_repository(&stderr) {
        return Ok(false);
    }
    Err(git_failed("git rev-parse failed", path, &out.stderr))
}

/// Whether git's verdict, the first line of `stderr` that `die()` wrote, is
/// that it found no repository. Only the start of that line is read, so a path
/// git repeats back after it cannot pass for the verdict.
fn found_no_repository(stderr: &str) -> bool {
    stderr
        .lines()
        .find(|line| line.starts_with("fatal: "))
        .is_some_and(|verdict| verdict.starts_with("fatal: not a git repository"))
}

/// Where a path sits relative to git repositories, classified precisely (unlike
/// the loose [`is_git_repo`]) so a gate can tell a root from a folder inside one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoPathKind {
    /// The root of a normal (non-bare) work tree.
    WorkTreeRoot,
    /// The root of a bare repository.
    BareRoot,
    /// A directory inside a work tree but not its root.
    InsideWorkTree {
        /// The work tree's root.
        root: PathBuf,
    },
    /// A directory inside git's internal directory (`.git/` of a normal repo,
    /// or the internals of a bare repo such as `objects/`).
    InsideGitDir {
        /// The git directory the path is inside.
        git_dir: PathBuf,
    },
    /// Not inside any git repository.
    NotARepo,
    /// Git could not be consulted (spawn failure, unparseable output). Gates
    /// fail open on this; mutations fail closed (the [`CommitState`] doctrine).
    Indeterminate,
}

/// What the directory an agent lives in is to a changes panel: a working
/// repository means the folder is itself a repository's top level, compared on
/// canonical paths, because git would otherwise answer about a parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderRepoStatus {
    /// The folder IS a repository's top level. The changes panel works here
    /// exactly as it does for a managed worktree.
    WorkingRepo,
    /// The folder sits inside a repository rooted elsewhere: everything the
    /// panel could show would belong to that other repository. For a worktree
    /// the person made, also a repository's top level that is not a worktree
    /// of its project's repository.
    InsideRepoRootedElsewhere,
    /// Git sees no repository here at all. Also the answer for a bare
    /// repository (no work tree to show) and for git's own internals.
    NoRepo,
    /// Git could not be consulted: the panel says so and every mutation is
    /// refused, failing closed on an unknown answer.
    Indeterminate,
    /// Nobody has looked yet: the probe spawned right after creation and again
    /// on restore has not landed.
    ///
    /// A wait, not a fault, though it gates like [`Self::Indeterminate`].
    Unprobed,
    /// The directory itself is gone from disk: its own verdict rather than a git
    /// error, because there is nothing to run git in.
    ///
    /// The sentence that names the path, and the remedy, differ by kind and live
    /// in [`crate::working_copy`].
    Missing,
}

impl FolderRepoStatus {
    /// Whether the changes panel shows a real repository view here.
    pub fn changes_panel_works(self) -> bool {
        match self {
            Self::WorkingRepo => true,
            Self::InsideRepoRootedElsewhere
            | Self::NoRepo
            | Self::Indeterminate
            | Self::Unprobed
            | Self::Missing => false,
        }
    }

    /// Whether staging, unstaging, discarding and committing are allowed; fails
    /// closed on [`Self::Indeterminate`], because a mutation on a guess writes.
    pub fn mutations_allowed(self) -> bool {
        match self {
            Self::WorkingRepo => true,
            Self::InsideRepoRootedElsewhere
            | Self::NoRepo
            | Self::Indeterminate
            | Self::Unprobed
            | Self::Missing => false,
        }
    }

    /// Whether git can see files written at this path, unlike whether the panel
    /// works: a folder inside somebody else's repository still gets the
    /// self-gitignoring seed, or an unignored upload directory pollutes their status.
    pub(crate) fn git_can_see_path(self) -> bool {
        match self {
            Self::WorkingRepo | Self::InsideRepoRootedElsewhere => true,
            Self::NoRepo | Self::Indeterminate | Self::Unprobed | Self::Missing => false,
        }
    }

    /// Why the changes region is quiet, in one sentence the user can act on; never
    /// "the repository is busy", which the non-repo error path would misreport.
    pub fn quiet_reason(self) -> &'static str {
        match self {
            // Never rendered (the panel works); answered so the match stays exhaustive.
            Self::WorkingRepo => "This folder is a git repository.",
            Self::InsideRepoRootedElsewhere => {
                "This folder sits inside a repository rooted elsewhere, so dux shows no changes for it. \
                 Point an agent at that repository's top level, or add it as a project, to work with its changes."
            }
            Self::NoRepo => {
                "This folder has no git repository, so there are no changes to show. \
                 Run git init in it and reopen this panel if you want dux to track its changes."
            }
            Self::Indeterminate => {
                "dux could not consult git about this folder, so it cannot say whether it has changes. \
                 Check that git is installed and that the folder is readable, then reopen this panel."
            }
            Self::Unprobed => {
                "dux is still looking at this folder to see whether it is a git repository. \
                 This should take a moment; nothing is wrong."
            }
            // The kind-neutral fallback. Every user-facing surface reaches the
            // path-naming sentence through `crate::working_copy::quiet_reason`.
            Self::Missing => {
                "The directory this agent runs in no longer exists on disk, so dux cannot show \
                 any changes for it."
            }
        }
    }
}

/// Whether a directory is really gone, still there, or could not be asked about
/// at all: `Path::exists()` reads every failed stat as deleted, a mount that is
/// merely down and a timeout included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DirectoryPresence {
    /// The stat succeeded. Something is at this path.
    Present,
    /// The stat failed in one of the two ways that mean nothing is there.
    Missing,
    /// The stat failed some other way, so dux does not know.
    Indeterminate,
}

/// Ask the filesystem whether a directory is there, classifying the failure:
/// `NotFound` and `NotADirectory` mean gone, any other error is Indeterminate.
///
/// `metadata` rather than `symlink_metadata`, measured: a dangling symlink
/// answers `Ok` for the latter, so a working copy pointing at nothing is gone.
pub(crate) fn directory_presence(path: &Path) -> DirectoryPresence {
    match fs::metadata(path) {
        Ok(_) => DirectoryPresence::Present,
        Err(err) => match err.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                DirectoryPresence::Missing
            }
            _ => DirectoryPresence::Indeterminate,
        },
    }
}

/// Classify a standalone agent's folder per [`FolderRepoStatus`]; a bare
/// repository and git's internals are both `NoRepo`, with no work tree to show.
pub fn folder_repo_status(path: &Path) -> FolderRepoStatus {
    // Asked before git, because git walks UP: run in a directory that is gone
    // and the answer is about a parent instead of this missing one.
    match directory_presence(path) {
        DirectoryPresence::Present => {}
        DirectoryPresence::Missing => return FolderRepoStatus::Missing,
        // A stat that failed any other way is a question dux could not get an
        // answer to, which is what Indeterminate already says.
        DirectoryPresence::Indeterminate => return FolderRepoStatus::Indeterminate,
    }
    match repo_path_kind(path) {
        RepoPathKind::WorkTreeRoot => FolderRepoStatus::WorkingRepo,
        RepoPathKind::InsideWorkTree { .. } => FolderRepoStatus::InsideRepoRootedElsewhere,
        RepoPathKind::BareRoot | RepoPathKind::InsideGitDir { .. } | RepoPathKind::NotARepo => {
            FolderRepoStatus::NoRepo
        }
        RepoPathKind::Indeterminate => FolderRepoStatus::Indeterminate,
    }
}

/// Classify a managed agent's working copy per [`FolderRepoStatus`] with a single
/// stat: dux created this worktree, so only its presence can change, which keeps
/// the probe cheap enough for the changed-files cadence.
///
/// A stat that failed some other way is Indeterminate rather than Missing, so an
/// unreachable mount is not recreated somewhere else while it is still there.
pub fn managed_worktree_status(path: &Path) -> FolderRepoStatus {
    match directory_presence(path) {
        DirectoryPresence::Present => FolderRepoStatus::WorkingRepo,
        DirectoryPresence::Missing => FolderRepoStatus::Missing,
        DirectoryPresence::Indeterminate => FolderRepoStatus::Indeterminate,
    }
}

/// Classify an agent's worktree that the person made: [`folder_repo_status`],
/// and for a repository's top level also whether its git common directory is
/// the one of the project checked out at `project`. Another repository's top
/// level answers [`FolderRepoStatus::InsideRepoRootedElsewhere`], and a common
/// directory git cannot name on either side answers `Indeterminate`.
pub fn external_worktree_status(path: &Path, project: &Path) -> FolderRepoStatus {
    let status = folder_repo_status(path);
    if status != FolderRepoStatus::WorkingRepo {
        return status;
    }
    let common_dir = |dir: &Path| {
        git_printed_path(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .and_then(|printed| printed.canonicalize().ok())
    };
    match (common_dir(path), common_dir(project)) {
        (Some(its), Some(projects)) if its == projects => FolderRepoStatus::WorkingRepo,
        (Some(_), Some(_)) => FolderRepoStatus::InsideRepoRootedElsewhere,
        _ => FolderRepoStatus::Indeterminate,
    }
}

/// The canonical git common directory of the repository whose work tree has
/// `path` as its top level, from one `rev-parse`; `None` when `path` is not a
/// work tree's top level, git walking up to another included. A check, not a
/// classifier: [`folder_repo_status`] says why.
pub fn top_level_common_dir(path: &Path) -> Option<PathBuf> {
    let (top, common) = work_tree_identity(path)?;
    (path.canonicalize().ok()? == top).then_some(common)
}

/// The top level of the work tree `path` is in and that repository's git
/// common directory, both canonical, from one `rev-parse`; `None` when git does
/// not name both, as for a folder in no work tree, a bare repository or git's
/// own internals.
pub fn work_tree_identity(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let out = work_tree_identity_command(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    work_tree_identity_from(&out)
}

/// Git did not answer a question in time, or could not be run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GitDidNotAnswer;

/// [`work_tree_identity`], with git stopped at `timeout`.
///
/// # Errors
///
/// When git did not answer by then or could not be run.
pub(crate) fn work_tree_identity_within(
    path: &Path,
    timeout: std::time::Duration,
) -> Result<Option<(PathBuf, PathBuf)>, GitDidNotAnswer> {
    match crate::bounded_command::run_command_with_timeout(
        work_tree_identity_command(path),
        crate::bounded_command::ChildGroup::New,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        "git",
    ) {
        crate::bounded_command::CommandOutcome::Completed(out) => Ok(work_tree_identity_from(&out)),
        crate::bounded_command::CommandOutcome::TimedOut
        | crate::bounded_command::CommandOutcome::Failed(_)
        | crate::bounded_command::CommandOutcome::NotFound(_) => Err(GitDidNotAnswer),
    }
}

fn work_tree_identity_command(path: &Path) -> Command {
    let mut command = git_program();
    command.arg("-C").arg(path).args([
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    ]);
    command
}

fn work_tree_identity_from(out: &std::process::Output) -> Option<(PathBuf, PathBuf)> {
    if !out.status.success() {
        return None;
    }
    let mut lines = out.stdout.split(|byte| *byte == b'\n');
    let top = path_from_git_output(lines.next().filter(|line| !line.is_empty())?);
    let common = path_from_git_output(lines.next().filter(|line| !line.is_empty())?);
    // A path holding a newline would print more lines than two: no answer.
    if lines.any(|line| !line.is_empty()) {
        return None;
    }
    Some((top.canonicalize().ok()?, common.canonicalize().ok()?))
}

/// A path git printed, from its raw bytes with the line ending trimmed: git
/// prints path bytes verbatim, so a name that is not UTF-8 keeps its bytes.
fn path_from_git_output(stdout: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = stdout;
    while let [rest @ .., b'\n' | b'\r'] = bytes {
        bytes = rest;
    }
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// Classify `path` per [`RepoPathKind`] using plumbing only; the
/// `--is-inside-git-dir` rung covers `.git`, where `--git-dir` succeeds but
/// `--show-toplevel` exits 128 (measured), which would otherwise read Indeterminate.
pub fn repo_path_kind(path: &Path) -> RepoPathKind {
    let run = |args: &[&str]| -> Option<std::process::Output> {
        git_program()
            .arg("-C")
            .arg(path)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .ok()
    };
    // Rung 1: is git willing to talk about this path at all?
    match run(&["rev-parse", "--git-dir"]) {
        Some(out) if out.status.success() => {}
        Some(_) => return RepoPathKind::NotARepo,
        None => return RepoPathKind::Indeterminate,
    }
    let capture = |args: &[&str]| -> Option<String> {
        run(args).filter(|out| out.status.success()).map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim_end_matches(['\n', '\r'])
                .to_string()
        })
    };
    // Path outputs come from the RAW bytes, never `from_utf8_lossy`: git prints
    // path bytes verbatim, and a non-UTF8 repo path would fail canonicalization.
    let capture_path = |args: &[&str]| -> Option<PathBuf> {
        run(args)
            .filter(|out| out.status.success())
            .map(|out| path_from_git_output(&out.stdout))
    };
    // Rung 2: bare repositories. The bare root is addable; a folder inside a
    // bare repo (objects/, refs/, ...) is git internals and must not be.
    match capture(&["rev-parse", "--is-bare-repository"]).as_deref() {
        Some("true") => {
            let Some(git_dir) = capture_path(&["rev-parse", "--absolute-git-dir"]) else {
                return RepoPathKind::Indeterminate;
            };
            let (Ok(canon_git_dir), Ok(canon_path)) = (git_dir.canonicalize(), path.canonicalize())
            else {
                return RepoPathKind::Indeterminate;
            };
            if canon_git_dir == canon_path {
                return RepoPathKind::BareRoot;
            }
            return RepoPathKind::InsideGitDir { git_dir };
        }
        Some(_) => {}
        None => return RepoPathKind::Indeterminate,
    }
    // Rung 3: inside a normal repo's .git directory (see the doc above).
    match capture(&["rev-parse", "--is-inside-git-dir"]).as_deref() {
        Some("true") => {
            let Some(git_dir) = capture_path(&["rev-parse", "--absolute-git-dir"]) else {
                return RepoPathKind::Indeterminate;
            };
            return RepoPathKind::InsideGitDir { git_dir };
        }
        Some(_) => {}
        None => return RepoPathKind::Indeterminate,
    }
    // Rung 4: work tree root vs a folder inside the work tree.
    let Some(toplevel) = capture_path(&["rev-parse", "--show-toplevel"]) else {
        return RepoPathKind::Indeterminate;
    };
    let (Ok(canon_top), Ok(canon_path)) = (toplevel.canonicalize(), path.canonicalize()) else {
        return RepoPathKind::Indeterminate;
    };
    if canon_top == canon_path {
        RepoPathKind::WorkTreeRoot
    } else {
        RepoPathKind::InsideWorkTree { root: toplevel }
    }
}

/// Initialize a new git repository in `path` (`git init`), honouring the user's
/// `init.defaultBranch`; `git init` runs no hooks. Exit status only.
///
/// # Errors
///
/// Fails when git cannot be run or `git init` fails, with git's own reason.
pub fn init_repo(path: &Path) -> Result<()> {
    let out = git_program()
        .arg("-C")
        .arg(path)
        .arg("init")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to run git init in {}", path.display()))?;
    if !out.status.success() {
        return Err(git_failed(
            format!("git init failed in {}", path.display()),
            path,
            &out.stderr,
        ));
    }
    Ok(())
}

/// Whether a repository's HEAD resolves to a commit, distinguishing a real
/// git failure from a genuinely unborn HEAD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitState {
    /// HEAD resolves to a commit: the repo has history.
    Born,
    /// A valid repo whose HEAD is unborn (fresh `git init`): the branch named by
    /// HEAD does not exist under `refs/heads/` until the first commit.
    Unborn,
    /// Could not determine (git failed, not a repo, permission or I/O error),
    /// never to be conflated with `Unborn`: a gate proceeds on it, a mutation refuses.
    Indeterminate,
}

/// Precise, fail-closed probe: `git rev-parse --verify --quiet HEAD` exits 0 for
/// `Born`, 1 for `Unborn`, and anything else, a spawn error included, is
/// `Indeterminate`. Prefer it over [`repo_has_commits`] for a hard decision.
pub fn repo_commit_state(path: &Path) -> CommitState {
    repo_commit_state_checked(path).unwrap_or(CommitState::Indeterminate)
}

/// [`repo_commit_state`] with git's own words in place of `Indeterminate`.
///
/// # Errors
///
/// When git cannot be run or fails, so the state is not known.
pub fn repo_commit_state_checked(path: &Path) -> Result<CommitState> {
    let out = git_program()
        .args([
            "-C",
            path.to_string_lossy().as_ref(),
            "rev-parse",
            "--verify",
            "--quiet",
            "HEAD",
        ])
        .stdin(Stdio::null())
        .output()
        .context("dux could not run git")?;
    match out.status.code() {
        Some(0) => Ok(CommitState::Born),
        Some(1) => Ok(CommitState::Unborn),
        _ => Err(git_failed("git rev-parse failed", path, &out.stderr)),
    }
}

/// Whether the repository at `path` has at least one commit, the fail-open
/// convenience form (any inability to tell is `false`); use [`repo_commit_state`]
/// where the distinction matters.
pub fn repo_has_commits(path: &Path) -> bool {
    matches!(repo_commit_state(path), CommitState::Born)
}

/// The address dux signs its own bootstrap commit with when git refuses the
/// commit for want of one; `localhost` is reserved, so it reads as machine-made.
const BOOTSTRAP_IDENTITY_EMAIL: &str = "dux@localhost";

/// The name that goes with it, used only when the repo has no `user.name` to
/// keep.
const BOOTSTRAP_IDENTITY_NAME: &str = "dux";

/// git's wording when it refuses a commit because it cannot work out who is
/// making it, measured on git 2.55: a hostname with no address,
/// `user.useConfigOnly` with nothing configured, and an empty configured name.
const IDENTITY_FAILURE_MARKERS: [&str; 4] = [
    "identity unknown",
    "unable to auto-detect",
    "no email was given",
    "empty ident name",
];

/// Whether `stderr` is git declining for want of an identity rather than for any
/// other reason. Only this failure is worth a second attempt.
fn is_identity_failure(stderr: &str) -> bool {
    let lowered = stderr.to_ascii_lowercase();
    IDENTITY_FAILURE_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

/// Whether the repo can already tell git a `user.name`. An unreadable or empty
/// value counts as none, so the retry supplies one.
fn has_configured_user_name(repo: &Path) -> bool {
    git_program()
        .arg("-C")
        .arg(repo)
        .args(["config", "--get", "user.name"])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|out| {
            out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty()
        })
}

/// Build the empty-tree commit object, `overrides` prepended as `-c` pairs, with
/// signing off so a prompt cannot block and hooks off; returns the sha, or git's
/// stderr.
fn commit_tree(
    path: &Path,
    tree: &str,
    overrides: &[String],
) -> std::result::Result<String, String> {
    let out = commit_tree_command(path, tree, overrides)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("failed to run git commit-tree: {err}"))?;
    if !out.status.success() {
        return Err(stderr_said(&out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn commit_tree_command(path: &Path, tree: &str, overrides: &[String]) -> Command {
    let mut command = git_program();
    command.arg("-C").arg(path);
    command.args([
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
    ]);
    for override_pair in overrides {
        command.arg("-c").arg(override_pair);
    }
    command.args(["commit-tree", tree, "-m", "Initial commit"]);
    // git's identity refusal is matched by `is_identity_failure`, so it must
    // not be translated.
    command.env("LC_ALL", "C");
    command
}

/// Creates an empty initial commit so an otherwise-unborn repo gains a root
/// commit and can back worktrees, and returns the branch it landed on.
///
/// Built with plumbing (`hash-object`, `commit-tree`, `update-ref`) so no hooks
/// run, nothing staged can be baked in, and the ref update is a compare-and-swap
/// that also works in a bare repo. The commit is retried once, with
/// `dux@localhost`, only when git refuses it for want of an identity.
///
/// # Errors
///
/// Fails when the index holds staged changes, git's state cannot be determined,
/// an unborn HEAD is detached, another writer created the first commit meanwhile,
/// or a git step fails. A repo that is already born is idempotent success, and
/// the branch it returns is empty when its HEAD is detached.
pub fn create_initial_commit(path: &Path) -> Result<String> {
    let repo = path.to_string_lossy();
    // Fail closed on commit state: only a confirmed-unborn repo is bootstrapped;
    // a born one is idempotent success returning its current branch.
    match repo_commit_state(path) {
        CommitState::Born => return Ok(current_branch_opt(path)?.unwrap_or_default()),
        CommitState::Unborn => {}
        CommitState::Indeterminate => {
            return Err(anyhow!(
                "couldn't determine the commit state of {}, so refusing to create an initial commit",
                path.display()
            ));
        }
    }
    // Courtesy refuse-if-staged: the commit uses an empty tree, so this cannot
    // leak staged content, it only avoids adding a project over pending work.
    let staged = git_program()
        .args([
            "-C",
            repo.as_ref(),
            "diff",
            "--cached",
            "--quiet",
            // A submodule `.gitmodules` or the config ignores still counts.
            "--ignore-submodules=none",
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to inspect the index of {}", path.display()))?;
    match staged.status.code() {
        Some(0) => {}
        Some(1) => {
            return Err(anyhow!(
                "refusing to create an initial commit in {}: you have staged changes. Commit or unstage them first, then add the project.",
                path.display()
            ));
        }
        _ => {
            return Err(git_failed(
                format!("failed to inspect the index of {}", path.display()),
                path,
                &staged.stderr,
            ));
        }
    }
    // Confirmed unborn, so the symbolic HEAD exists: its full ref is the branch
    // the commit lands on (a detached unborn HEAD is reported, never guessed).
    let head_ref = run_git_capture(
        path,
        &["symbolic-ref", "HEAD"],
        "resolve the current branch",
    )?;
    let short = head_ref
        .strip_prefix("refs/heads/")
        .unwrap_or(&head_ref)
        .to_string();
    // Build the empty-tree commit object with plumbing (no index, no hooks).
    let empty_tree = run_git_capture(
        path,
        &["hash-object", "-t", "tree", NULL_DEVICE],
        "compute the empty tree",
    )?;
    let commit = match commit_tree(path, &empty_tree, &[]) {
        Ok(sha) => sha,
        Err(refusal) if is_identity_failure(&refusal) => {
            // Supply only what git is missing: the address always, the name only
            // where the repo has none of its own to keep.
            let mut overrides = vec![format!("user.email={BOOTSTRAP_IDENTITY_EMAIL}")];
            if !has_configured_user_name(path) {
                overrides.push(format!("user.name={BOOTSTRAP_IDENTITY_NAME}"));
            }
            commit_tree(path, &empty_tree, &overrides).map_err(|retry| {
                anyhow!(
                    "failed to create the initial commit object for {}: {retry}",
                    path.display()
                )
            })?
        }
        Err(other) => {
            return Err(anyhow!(
                "failed to create the initial commit object for {}: {other}",
                path.display()
            ));
        }
    };
    // Land it atomically: an empty old-value requires the branch not to exist yet,
    // and hooksPath at /dev/null keeps the ref update from running a hook.
    let update = git_program()
        .args([
            "-C",
            repo.as_ref(),
            "-c",
            "core.hooksPath=/dev/null",
            "update-ref",
            &head_ref,
            &commit,
            "",
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to create initial commit in {}", path.display()))?;
    if !update.status.success() {
        // The CAS lost the race, likely to another writer: a now-Born repo is
        // idempotent success, re-resolving the branch fresh rather than pre-race.
        if repo_commit_state(path) == CommitState::Born {
            return Ok(current_branch_opt(path)?.unwrap_or_default());
        }
        return Err(git_failed(
            format!("couldn't create the initial commit in {}", path.display()),
            path,
            &update.stderr,
        ));
    }
    // Return the branch that actually landed, not a name resolved before the
    // commit, which a concurrent HEAD change could make stale.
    Ok(short)
}

/// `stdout` with only the line ends git printed taken off, never a whole trim:
/// a branch name may end in Unicode whitespace and trimming would rename it.
fn stdout_without_line_ends(stdout: &[u8]) -> String {
    String::from_utf8_lossy(stdout)
        .trim_end_matches(['\n', '\r'])
        .to_string()
}

/// The words of a git failure, `failed to {what} for {path}`, with the names in
/// `what` kept as names.
fn failed_to(what: &crate::prose::Prose, path: &Path) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("failed to ")
        .then(what.clone())
        .text(format!(" for {}", path.display()))
}

/// `sentence` as an error whose names stay names for the surface that shows it.
fn named(sentence: crate::prose::Prose) -> crate::answer::Refused {
    crate::answer::Refused::prose(sentence)
}

/// [`named`], as an `anyhow` error.
fn named_error(sentence: crate::prose::Prose) -> anyhow::Error {
    named(sentence).into()
}

/// Run a git command producing a single line of stdout (a SHA, a ref, …), with
/// its line end taken off; `Err` carries the stderr, and stdin is detached.
fn run_git_capture(
    path: &Path,
    args: &[&str],
    what: impl Into<crate::prose::Prose>,
) -> Result<String> {
    let what = what.into();
    let out = git_program()
        .arg("-C")
        .arg(path)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| named(failed_to(&what, path)))?;
    if !out.status.success() {
        return Err(git_failed(failed_to(&what, path), path, &out.stderr));
    }
    Ok(stdout_without_line_ends(&out.stdout))
}

/// Every worktree of the repository at `repo_path`, the main one included.
///
/// # Errors
///
/// Fails when git cannot be run or `git worktree list` fails.
pub fn list_worktrees(repo_path: &Path) -> Result<Vec<GitWorktree>> {
    let output = read_output(git_program().args([
        "-C",
        repo_path.to_string_lossy().as_ref(),
        "worktree",
        "list",
        "--porcelain",
        "-z",
    ]))
    .with_context(|| format!("failed to list worktrees for {}", repo_path.display()))?;
    if !output.status.success() {
        return Err(git_failed(
            format!("git worktree list failed for {}", repo_path.display()),
            repo_path,
            &output.stderr,
        ));
    }
    Ok(parse_worktree_list_porcelain_z(&output.stdout))
}

pub(crate) fn parse_worktree_list_porcelain_z(bytes: &[u8]) -> Vec<GitWorktree> {
    use std::os::unix::ffi::OsStrExt;
    let mut worktrees = Vec::new();
    let mut current: Option<GitWorktree> = None;

    for raw in bytes.split(|byte| *byte == 0) {
        if raw.is_empty() {
            if let Some(entry) = current.take() {
                worktrees.push(entry);
            }
            continue;
        }
        if let Some(path) = raw.strip_prefix(b"worktree ") {
            if let Some(entry) = current.take() {
                worktrees.push(entry);
            }
            current = Some(GitWorktree {
                path: PathBuf::from(std::ffi::OsStr::from_bytes(path)),
                role: if worktrees.is_empty() {
                    WorktreeRole::Main
                } else {
                    WorktreeRole::Linked
                },
                ..GitWorktree::default()
            });
            continue;
        }
        let token = String::from_utf8_lossy(raw);
        if let Some(head) = token.strip_prefix("HEAD ") {
            if let Some(entry) = &mut current {
                entry.head = Some(head.to_string());
            }
        } else if let Some(branch) = token.strip_prefix("branch ") {
            if let Some(entry) = &mut current {
                entry.branch_name = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            }
        } else if let Some(entry) = &mut current {
            // `locked` and `prunable` may carry a reason after a space.
            match token.split(' ').next() {
                Some("detached") => entry.detached = true,
                Some("bare") => entry.role = WorktreeRole::Bare,
                Some("locked") => entry.locked = true,
                Some("prunable") => entry.prunable = true,
                _ => {}
            }
        }
    }

    if let Some(entry) = current {
        worktrees.push(entry);
    }

    worktrees
}

/// Fast-forwards the checked-out branch from `origin`; see [`pull_origin_branch`]
/// for the fetch bound (`[git] network_timeout_seconds` when `timeout` is `None`).
#[cfg(test)]
pub(crate) fn pull_current_branch(
    repo_path: &Path,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<()> {
    pull_current_branch_with(repo_path, guard, timeout, started_by, RemoteRule::Dux)
}

/// Fast-forwards the checked-out branch from `origin` under `rule`; see
/// [`pull_origin_branch`] for the fetch bound (`[git] network_timeout_seconds`
/// when `timeout` is `None`).
///
/// # Errors
///
/// When HEAD is detached, the fetch or the fast-forward fails, and under
/// [`RemoteRule::Persons`] when the branch tracks nothing or anything but
/// `origin/<branch>`, or its configuration cannot be read.
pub(crate) fn pull_current_branch_with(
    repo_path: &Path,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
    rule: RemoteRule,
) -> Result<()> {
    let Some(branch) = current_branch_opt(repo_path)? else {
        return Err(anyhow!(
            "HEAD is detached; check out a branch before pulling"
        ));
    };
    match rule {
        RemoteRule::Dux => {}
        RemoteRule::Persons => {
            match BranchRemotes::read(repo_path, &branch)?.tracks_elsewhere(&branch) {
                Ok(None) => {}
                Ok(Some(elsewhere)) => {
                    return Err(
                        KnownCause::foreign_remote(&branch, &elsewhere, RemoteMove::Pull).into(),
                    );
                }
                Err(()) => return Err(KnownCause::no_upstream_to_pull(&branch).into()),
            }
        }
    }
    pull_origin_branch(repo_path, &branch, guard, timeout, started_by)
}

/// Switches to `branch` and fast-forwards it from `origin`, the fetch stopped
/// at `timeout` as [`pull_current_branch`]'s is.
pub(crate) fn pull_branch(
    repo_path: &Path,
    branch: &str,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<()> {
    switch_branch_if_needed(repo_path, branch, guard)?;
    pull_origin_branch(repo_path, branch, guard, timeout, started_by)
}

pub(crate) fn switch_branch_if_needed(
    repo_path: &Path,
    branch: &str,
    guard: &crate::checkout_move::CheckoutMoveGuard,
) -> Result<()> {
    // A detached HEAD has no current branch to compare, so it simply switches.
    let current = current_branch_opt(repo_path)?;
    if current.as_deref() != Some(branch) {
        switch_branch(repo_path, branch, guard)?;
    }
    Ok(())
}

/// True when the repo has an `origin` remote. Exit-status only, per the
/// git-safety rules for imperative commands.
pub(crate) fn has_origin_remote(repo_path: &Path) -> Result<bool> {
    let status = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "remote",
            "get-url",
            "origin",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| {
            format!(
                "failed to run git remote get-url in {}",
                repo_path.display()
            )
        })?;
    Ok(status.success())
}

/// A git command dux runs that moves files in a working tree, or fills a new one.
#[derive(Clone, Copy, Debug)]
enum TreeMove {
    Switch,
    Merge,
    /// Restoring a path from the index (a discard).
    Checkout,
    WorktreeAdd,
}

/// A `git` command with background auto-maintenance off: `fetch`, `merge` and
/// `commit` start a detached `maintenance run --auto` that since git 2.54 prunes
/// worktrees, deleting a `worktree add`'s admin folder before it is locked. The
/// race is narrowed, not closed, so a lost `worktree add` is retried once.
fn git_without_auto_maintenance() -> Command {
    let mut command = git_program();
    command.args(["-c", "maintenance.auto=false"]);
    command
}

/// Run `git <args>` in `repo` against a remote with no terminal to ask on,
/// `started_by` deciding whether an askpass may, no auto-maintenance, and the
/// process group stopped at `timeout`; `label` names the command in failure text.
fn network_git(
    repo: &Path,
    args: &[&str],
    label: &str,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<std::process::Output> {
    network_git_in(repo, args, label, timeout, started_by, &[])
}

/// [`network_git`] with `env` set on git first, as [`clone::network_git_command`] sets it.
fn network_git_in(
    repo: &Path,
    args: &[&str],
    label: &str,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
    env: &[(&str, &str)],
) -> Result<std::process::Output> {
    let mut command = clone::network_git_command(started_by, env);
    command
        .args(["-c", "maintenance.auto=false", "-C"])
        .arg(repo)
        .args(args);
    let Some(timeout) = timeout else {
        return command
            .output()
            .with_context(|| format!("failed to run {label} in {}", repo.display()));
    };
    match crate::bounded_command::run_command_with_timeout(
        command,
        crate::bounded_command::ChildGroup::SessionSetByCaller,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        label,
    ) {
        crate::bounded_command::CommandOutcome::Completed(output) => Ok(output),
        crate::bounded_command::CommandOutcome::TimedOut => {
            logger::warn(&format!(
                "{label} in {} ran past {}s and was stopped",
                repo.display(),
                crate::duration_text::whole_seconds(timeout)
            ));
            Err(KnownCause::timed_out(label, timeout).into())
        }
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => Err(anyhow!(
            "failed to run {label} in {}: {err}",
            repo.display()
        )),
    }
}

/// `git <subcommand>` in `repo` for a [`TreeMove`], never recursing into
/// submodules whatever the user's config says, because the move check looks at
/// this repository's own tree only; `--no-recurse-submodules` goes where taken.
fn tree_move(repo: &Path, kind: TreeMove) -> Command {
    let mut command = git_without_auto_maintenance();
    command
        .args(["-c", "submodule.recurse=false", "-C"])
        .arg(repo);
    match kind {
        TreeMove::Switch => command.args(["switch", "--no-recurse-submodules"]),
        TreeMove::Checkout => command.args(["checkout", "--no-recurse-submodules"]),
        TreeMove::Merge => command.arg("merge"),
        TreeMove::WorktreeAdd => command.args(["worktree", "add"]),
    };
    command
}

/// Fast-forwards `branch` from `origin`: a fetch, a [`KnownCause`] when the branch and
/// origin's copy each hold commits the other lacks, the check that the move removes no
/// folder something lives in ([`crate::checkout_move`]), then a fast-forward merge of
/// exactly what was fetched. The refspec is fully qualified so an option-looking branch
/// name cannot be read as a flag (measured on git 2.55 with `git pull`), and the merge
/// takes the fetched commit's object id from this checkout's own `FETCH_HEAD`.
fn pull_origin_branch(
    repo_path: &Path,
    branch: &str,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<()> {
    let incoming = fetch_branch_from_origin(repo_path, branch, timeout, started_by)?;
    if let Some(divergence) = divergence_from(repo_path, branch, &incoming)? {
        return Err(KnownCause::diverged(branch, &divergence).into());
    }
    fast_forward_checkout(repo_path, &incoming, guard).map_err(FastForwardStop::into_error)
}

/// Fetches `branch` from `origin` and answers the commit it fetched, read from this
/// checkout's own `FETCH_HEAD`; see [`pull_origin_branch`] for why the refspec is full.
/// The fetch names `refs/remotes/origin/<branch>` as its destination, so the commit is
/// recorded as origin's even when the remote's configured fetch refspec leaves the
/// branch out; dux's own unpushed-work counts read that ref.
fn fetch_branch_from_origin(
    repo_path: &Path,
    branch: &str,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<String> {
    let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
    let output = network_git(
        repo_path,
        &["fetch", "origin", "--", &refspec],
        "git fetch",
        timeout,
        started_by,
    )?;
    if !output.status.success() {
        return Err(network_failure("git fetch", repo_path, &output));
    }
    crate::checkout_move::commit_id(repo_path, "FETCH_HEAD")?
        .ok_or_else(|| anyhow!("git fetch of {branch} from origin left no commit to merge"))
}

/// Fast-forwards the checked-out branch to `incoming`, a fetched commit id.
fn fast_forward_checkout(
    repo_path: &Path,
    incoming: &str,
    guard: &crate::checkout_move::CheckoutMoveGuard,
) -> std::result::Result<(), FastForwardStop> {
    // Only a fast-forward moves the tree: an up-to-date or diverged checkout
    // is left where it is (git says which below), so there is nothing to ask.
    let head =
        crate::checkout_move::commit_id(repo_path, "HEAD").map_err(FastForwardStop::Failed)?;
    let moves = match &head {
        None => true,
        Some(head) => {
            head != incoming
                && is_ancestor(repo_path, head, incoming).map_err(FastForwardStop::Failed)?
        }
    };
    let _clearance = if moves {
        Some(guard.clear(repo_path, incoming, "pull").map_err(|error| {
            match error.downcast_ref::<crate::checkout_move::Refusal>() {
                Some(refusal) => FastForwardStop::Refused(refusal.blocker(), error),
                None => FastForwardStop::Failed(error),
            }
        })?)
    } else {
        None
    };
    // The merge changes the index, so it takes the checkout's lane like every
    // other change dux makes there; the fetch above never holds a turn.
    let _turn = crate::changes_lane::ticket(repo_path).wait();
    let lock = IndexLockWait::before_change(repo_path);
    let output = tree_move(repo_path, TreeMove::Merge)
        .args(["--ff-only", "--no-edit", incoming])
        .output()
        .map_err(|error| FastForwardStop::Failed(error.into()))?;
    if !output.status.success() {
        return Err(FastForwardStop::Failed(lock.explain(
            git_failure("git merge --ff-only", repo_path, &output),
            &output,
            Some(repo_path),
        )));
    }
    Ok(())
}

/// Why [`fast_forward_checkout`] did not move the checkout.
enum FastForwardStop {
    /// dux declined the move: a [`crate::checkout_move::Refusal`].
    Refused(crate::destructive::Blocker, anyhow::Error),
    /// Git or a check on the way failed; the text is git's.
    Failed(anyhow::Error),
}

impl FastForwardStop {
    fn into_error(self) -> anyhow::Error {
        match self {
            Self::Refused(_, error) | Self::Failed(error) => error,
        }
    }
}

/// How a local leading branch and origin's copy of it have each moved on from the
/// commit they share.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Divergence {
    /// The commit id just fetched from origin.
    pub origin_tip: String,
    /// How many commits the local branch has that origin lacks.
    pub local_only: u32,
    /// How many commits origin has that the local branch lacks.
    pub origin_only: u32,
}

/// What the pull before a new agent left as the commit to start it from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PulledBase {
    /// The local branch, fast-forwarded or already current.
    Local,
    /// Both sides moved on, so the local branch was left alone; the agent starts at
    /// origin's commit.
    Diverged(Divergence),
}

/// Why the pull before a new agent did not finish.
#[derive(Debug)]
pub(crate) enum PullFailure {
    /// origin could not be asked, or the fetch failed.
    Fetch(anyhow::Error),
    /// dux declined to move the checkout; the error says why, for the log.
    Refused(crate::destructive::Blocker, anyhow::Error),
    /// The fetch worked and the fast-forward did not; the error carries git's own text.
    FastForward(anyhow::Error),
}

/// The pull before a new agent on `branch`, which the checkout is already on: a fetch,
/// then a fast-forward unless both sides moved on, in which case nothing in the
/// project changes and the divergence is answered for the caller to start from.
pub(crate) fn pull_for_new_agent(
    repo_path: &Path,
    branch: &str,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> std::result::Result<PulledBase, PullFailure> {
    let incoming = fetch_branch_from_origin(repo_path, branch, timeout, started_by)
        .map_err(PullFailure::Fetch)?;
    if let Some(divergence) =
        divergence_from(repo_path, branch, &incoming).map_err(PullFailure::FastForward)?
    {
        return Ok(PulledBase::Diverged(divergence));
    }
    fast_forward_checkout(repo_path, &incoming, guard).map_err(|stop| match stop {
        FastForwardStop::Refused(blocker, error) => PullFailure::Refused(blocker, error),
        FastForwardStop::Failed(error) => PullFailure::FastForward(error),
    })?;
    Ok(PulledBase::Local)
}

/// The divergence of local `branch` from commit `incoming`, or `None` when one is an
/// ancestor of the other, which a fast-forward or no move at all settles.
fn divergence_from(repo_path: &Path, branch: &str, incoming: &str) -> Result<Option<Divergence>> {
    let Some(local) = crate::checkout_move::commit_id(repo_path, &format!("refs/heads/{branch}"))?
    else {
        return Ok(None);
    };
    if is_ancestor(repo_path, &local, incoming)? || is_ancestor(repo_path, incoming, &local)? {
        return Ok(None);
    }
    Ok(Some(Divergence {
        origin_tip: incoming.to_string(),
        local_only: commits_not_in(repo_path, &local, incoming)?,
        origin_only: commits_not_in(repo_path, incoming, &local)?,
    }))
}

/// The divergence of local `branch` from origin's copy as dux last fetched it, read from
/// `refs/remotes/origin/<branch>` without asking origin; `None` when that ref is missing or
/// one side contains the other.
pub(crate) fn recorded_divergence(repo_path: &Path, branch: &str) -> Result<Option<Divergence>> {
    let Some(origin) =
        crate::checkout_move::commit_id(repo_path, &format!("refs/remotes/origin/{branch}"))?
    else {
        return Ok(None);
    };
    divergence_from(repo_path, branch, &origin)
}

/// How many commits `have` reaches that `want` does not, both full commit ids.
fn commits_not_in(repo_path: &Path, have: &str, want: &str) -> Result<u32> {
    let text = run_git_capture(
        repo_path,
        &["rev-list", "--count", have, "--not", want, "--"],
        crate::prose::Prose::new().text("count the commits only one side has"),
    )?;
    text.parse::<u32>()
        .map_err(|_| anyhow!("git rev-list printed an unexpected count: {text}"))
}

/// Whether commit `ancestor` is an ancestor of commit `descendant` (both
/// object ids). Exit status only.
fn is_ancestor(repo_path: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let status = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "merge-base",
            "--is-ancestor",
            ancestor,
            descendant,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| format!("failed to run git merge-base in {}", repo_path.display()))?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(anyhow!(
            "git merge-base could not compare the checkout with what was fetched in {}",
            repo_path.display()
        )),
    }
}

/// The remote a local `branch` would start from: `origin` when it has the
/// branch, else the one remote that does; several with no origin is an error.
fn tracking_remote(repo_path: &Path, branch: &str) -> Result<String> {
    if crate::checkout_move::commit_id(repo_path, &format!("refs/remotes/origin/{branch}"))?
        .is_some()
    {
        return Ok("origin".to_string());
    }
    // A remote's name may hold a slash, so each remote this clone has is
    // asked for the branch rather than a ref split at a slash.
    let names = run_git_capture(repo_path, &["remote"], "list the remotes")?;
    let mut remotes = Vec::new();
    for remote in names.lines().map(str::trim).filter(|name| !name.is_empty()) {
        if crate::checkout_move::commit_id(repo_path, &format!("refs/remotes/{remote}/{branch}"))?
            .is_some()
        {
            remotes.push(remote.to_string());
        }
    }
    match remotes.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err(anyhow!(
            "dux did not switch to branch {branch}: there is no branch by that name in this \
             checkout or on any of its remotes"
        )),
        several => Err(anyhow!(
            "dux did not switch to branch {branch}: it exists on several remotes ({}) and none \
             of them is origin, so dux cannot tell which one to start it from; create the local \
             branch from the remote you want, then switch again",
            several.join(", ")
        )),
    }
}

/// Create local branch `name` tracking `<remote>/<name>` without switching; the
/// start point is fully qualified and the name follows `--`, defusing a dash.
fn create_tracking_branch_from(repo_path: &Path, name: &str, remote: &str) -> Result<()> {
    let start = format!("refs/remotes/{remote}/{name}");
    let output = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "branch",
            "--track",
            "--",
            name,
            &start,
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to run git branch in {}", repo_path.display()))?;
    if !output.status.success() {
        return Err(git_failure("git branch --track", repo_path, &output));
    }
    Ok(())
}

/// Switches `repo_path` to local branch `branch_name`, once `guard` has cleared
/// the move. With no local branch, dux creates it from the remote
/// [`tracking_remote`] picks, so `git switch` cannot pick a different one itself.
///
/// Fails with git's reason, tidied for a status; a switch that fails removes the
/// local branch it created.
pub(crate) fn switch_branch(
    repo_path: &Path,
    branch_name: &str,
    guard: &crate::checkout_move::CheckoutMoveGuard,
) -> Result<()> {
    let local = format!("refs/heads/{branch_name}");
    let (target, created) = if let Some(id) = crate::checkout_move::commit_id(repo_path, &local)? {
        (id, false)
    } else {
        let remote = tracking_remote(repo_path, branch_name)?;
        create_tracking_branch_from(repo_path, branch_name, &remote)?;
        let id = crate::checkout_move::commit_id(repo_path, &local)?.ok_or_else(|| {
            anyhow!(
                "dux did not switch to branch {branch_name}: the local branch it created \
                 from {remote} cannot be read back"
            )
        })?;
        (id, true)
    };
    let switched = guard
        .clear(repo_path, &target, "switch to the branch")
        .and_then(|_clearance| run_switch(repo_path, branch_name));
    // A switch that did not happen leaves nothing behind: the branch dux created
    // for it goes again, unless something has moved it.
    if switched.is_err() && created {
        remove_created_branch(repo_path, branch_name, &target);
    }
    switched
}

/// Delete local branch `name`, which dux created at `created_at`, only while it
/// still points there; best-effort, a branch that cannot be removed is logged.
fn remove_created_branch(repo_path: &Path, name: &str, created_at: &str) {
    let still_there = crate::checkout_move::commit_id(repo_path, &format!("refs/heads/{name}"))
        .ok()
        .flatten()
        .is_some_and(|id| id == created_at);
    if !still_there {
        return;
    }
    let output = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "branch",
            "-D",
            "--",
            name,
        ])
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {}
        Ok(output) => crate::logger::warn(&crate::format_whole!(
            "{:#}",
            git_failure("git branch -D", repo_path, &output)
        )),
        Err(err) => crate::logger::warn(&format!(
            "could not remove branch {name} that dux created for a refused switch in {}: {err}",
            repo_path.display()
        )),
    }
}

fn run_switch(repo_path: &Path, branch_name: &str) -> Result<()> {
    let output = tree_move(repo_path, TreeMove::Switch)
        // `--` so the branch is a REF and never an option: without it
        // `git switch --detach` detaches HEAD (measured on git 2.55).
        .args(["--", branch_name])
        .output()?;
    if !output.status.success() {
        return Err(git_failed(
            format!("git switch {branch_name} failed"),
            repo_path,
            &output.stderr,
        ));
    }
    Ok(())
}

/// Whether a branch exists locally or on `origin`, from `git rev-parse --verify
/// --quiet` exit status only.
pub fn branch_exists(repo_path: &Path, name: &str) -> Option<BranchLocation> {
    let repo = repo_path.to_string_lossy();
    let local_ref = format!("refs/heads/{name}");
    if ref_exists(repo_path, &local_ref) {
        return Some(BranchLocation::Local);
    }
    let remote_ref = format!("refs/remotes/origin/{name}");
    let remote = git_program()
        .args([
            "-C",
            repo.as_ref(),
            "rev-parse",
            "--verify",
            "--quiet",
            &remote_ref,
        ])
        .output()
        .is_ok_and(|o| o.status.success());
    if remote {
        return Some(BranchLocation::Remote);
    }
    None
}

/// Whether the repository has a local branch named `name`.
pub fn local_branch_exists(repo_path: &Path, name: &str) -> bool {
    ref_exists(repo_path, &format!("refs/heads/{name}"))
}

/// How long the pushed-branch probe waits for git; it reads only local refs, so
/// the bound is for a wedged filesystem or lock.
pub(crate) const PUSHED_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether branch `name` tracks a remote branch or a remote-tracking ref
/// carries its name, answered from this clone's refs, never by asking a remote.
///
/// Callers run it off the UI thread; each git call is bounded by
/// [`PUSHED_PROBE_TIMEOUT`]. Refnames are compared whole here, because
/// `for-each-ref` patterns also match every ref below a slash (`feat` matches
/// `feat/x`).
///
/// # Errors
///
/// Fails when git cannot be run, fails, or does not answer within [`PUSHED_PROBE_TIMEOUT`].
pub fn branch_is_pushed(repo_path: &Path, name: &str) -> Result<bool> {
    branch_is_pushed_within(repo_path, name, PUSHED_PROBE_TIMEOUT)
}

fn branch_is_pushed_within(
    repo_path: &Path,
    name: &str,
    timeout: std::time::Duration,
) -> Result<bool> {
    let what = crate::prose::Prose::new()
        .text("look for a pushed copy of branch ")
        .quoted(name);
    let local = format!("refs/heads/{name}");
    let remotes = run_git_capture_bounded(repo_path, &["remote"], timeout, &what)?;
    let listing = run_git_capture_bounded(
        repo_path,
        &[
            "for-each-ref",
            "--format=%(refname) %(upstream)",
            &local,
            "refs/remotes/",
        ],
        timeout,
        &what,
    )?;
    let tracking: Vec<String> = remotes
        .lines()
        .map(str::trim)
        .filter(|remote| !remote.is_empty())
        .map(|remote| format!("refs/remotes/{remote}/{name}"))
        .collect();
    Ok(listing.lines().any(|line| {
        let (refname, upstream) = line.split_once(' ').unwrap_or((line, ""));
        if refname == local {
            return upstream.starts_with("refs/remotes/");
        }
        // A remote's own `HEAD` is a pointer, not a branch anybody pushed.
        name != "HEAD" && tracking.iter().any(|tracked| tracked == refname)
    }))
}

/// [`run_git_capture`] bounded by `timeout`: past it the git process is killed
/// and the call fails, so a wedged repository cannot hold the thread asking.
fn run_git_capture_bounded(
    path: &Path,
    args: &[&str],
    timeout: std::time::Duration,
    what: &crate::prose::Prose,
) -> Result<String> {
    let mut cmd = git_program();
    cmd.arg("-C").arg(path).args(args);
    let output = match crate::bounded_command::run_command_with_timeout(
        cmd,
        crate::bounded_command::ChildGroup::New,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        "git",
    ) {
        crate::bounded_command::CommandOutcome::Completed(output) => output,
        crate::bounded_command::CommandOutcome::TimedOut => {
            return Err(named_error(failed_to(what, path).text(format!(
                ": git did not answer within {}s",
                crate::duration_text::whole_seconds(timeout)
            ))));
        }
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => {
            return Err(named_error(failed_to(what, path).text(format!(": {err}"))));
        }
    };
    if !output.status.success() {
        return Err(git_failed(failed_to(what, path), path, &output.stderr));
    }
    Ok(stdout_without_line_ends(&output.stdout))
}

/// Whether origin has branch `name` right now, asked of origin itself with
/// `ls-remote`; `Ok(false)` only when origin answered and has no such ref, and
/// any failure to ask is an `Err`, never a "no".
///
/// The refspec is fully qualified so a dash-leading name is not read as an
/// option, and the answer is the exact ref in the output, not the exit status.
/// Stopped at `timeout`, or never when it is `None`.
pub(crate) fn origin_has_branch(
    repo_path: &Path,
    name: &str,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<bool> {
    let full_ref = format!("refs/heads/{name}");
    let output = network_git(
        repo_path,
        &["ls-remote", "--exit-code", "origin", "--", &full_ref],
        "git ls-remote",
        timeout,
        started_by,
    )?;
    match output.status.code() {
        Some(0) => Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line.split('\t').nth(1) == Some(full_ref.as_str()))),
        Some(2) => Ok(false),
        _ => Err(git_failed(
            format!("git ls-remote origin failed in {}", repo_path.display()),
            repo_path,
            &output.stderr,
        )),
    }
}

/// One branch a project's base could move to, as [`list_branches`] reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchChoice {
    /// The short branch name (`develop`, `feature/x`), the same for a local
    /// branch and for one that exists only on origin.
    pub name: String,
    /// `Local` when `refs/heads/<name>` exists, `Remote` when only origin has it,
    /// so switching first creates the local branch ([`switch_branch`]).
    pub location: BranchLocation,
    /// The folder of another worktree that has this branch checked out, which
    /// makes git refuse it here; `None` for a free branch or this folder's own.
    pub held_by: Option<PathBuf>,
}

/// Every branch the folder at `repo_path` could be switched to: local branches,
/// then branches that exist only on `origin`, in refname order, each once.
///
/// Reads `for-each-ref` (plumbing) with NUL-separated fields, so any byte in a
/// worktree path parses safely; callers run it off the UI thread.
///
/// # Errors
///
/// Fails when git cannot be run or `for-each-ref` fails.
pub fn list_branches(repo_path: &Path) -> Result<Vec<BranchChoice>> {
    let output = git_program()
        .arg("-C")
        .arg(repo_path)
        .args([
            "for-each-ref",
            "--format=%(refname)%00%(worktreepath)%00",
            "--",
            "refs/heads",
            "refs/remotes/origin",
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to list branches for {}", repo_path.display()))?;
    if !output.status.success() {
        return Err(git_failure("git for-each-ref", repo_path, &output));
    }
    let mut locals: Vec<BranchChoice> = Vec::new();
    let mut remotes: Vec<BranchChoice> = Vec::new();
    for (refname, worktree) in parse_ref_worktree_records(&output.stdout) {
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            let held_by = (!worktree.as_os_str().is_empty())
                .then(|| worktree.clone())
                .filter(|holder| !same_folder(holder, repo_path));
            locals.push(BranchChoice {
                name: name.to_string(),
                location: BranchLocation::Local,
                held_by,
            });
        } else if let Some(name) = refname.strip_prefix("refs/remotes/origin/")
            && name != "HEAD"
        {
            remotes.push(BranchChoice {
                name: name.to_string(),
                location: BranchLocation::Remote,
                held_by: None,
            });
        }
    }
    let local_names: HashSet<String> = locals.iter().map(|c| c.name.clone()).collect();
    remotes.retain(|remote| !local_names.contains(&remote.name));
    let mut choices = locals;
    choices.extend(remotes);
    choices.retain(|choice| is_valid_branch_name(repo_path, &choice.name));
    Ok(choices)
}

/// Split `for-each-ref` records into `(refname, worktreepath)` pairs: each ends
/// in NUL plus the newline `for-each-ref` appends, so the newline leads the NEXT
/// refname and is stripped there. The worktree path is git's raw bytes, and a
/// refname that is not UTF-8 is skipped: no lossy decode invents a branch name.
fn parse_ref_worktree_records(bytes: &[u8]) -> Vec<(String, PathBuf)> {
    use std::os::unix::ffi::OsStrExt;
    let mut fields = bytes.split(|byte| *byte == 0);
    let mut records = Vec::new();
    while let (Some(refname), Some(worktree)) = (fields.next(), fields.next()) {
        let Ok(refname) = std::str::from_utf8(refname) else {
            continue;
        };
        let refname = refname.trim_start_matches('\n');
        if refname.is_empty() {
            continue;
        }
        records.push((
            refname.to_string(),
            PathBuf::from(std::ffi::OsStr::from_bytes(worktree)),
        ));
    }
    records
}

/// Whether git accepts `name` as a branch name (`check-ref-format --branch`).
///
/// Names from [`list_branches`] already passed git's refname rules, so only a
/// leading dash, `HEAD` and the `@` shorthands are put to git, which keeps a
/// repository with thousands of branches from paying one process per branch.
pub(crate) fn is_valid_branch_name(repo_path: &Path, name: &str) -> bool {
    if !(name.starts_with('-') || name == "HEAD" || name.contains('@')) {
        return true;
    }
    git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "check-ref-format",
            "--branch",
            name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The error [`fetch_origin_bounded`] answers when the fetch ran into its bound,
/// typed so a caller can tell "out of time" apart from a reason git gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FetchTimedOut {
    pub timeout: std::time::Duration,
}

impl std::fmt::Display for FetchTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "git fetch origin timed out after {}s and was stopped",
            crate::duration_text::whole_seconds(self.timeout)
        )
    }
}

impl std::error::Error for FetchTimedOut {}

/// `git fetch origin` in `repo_path`, quiet, with maintenance off so a fetch
/// never starts a background run of its own.
fn fetch_origin_command(repo_path: &Path, started_by: StartedBy) -> Command {
    let mut command = clone::network_git_command(started_by, &[]);
    command.args([
        "-c",
        "maintenance.auto=false",
        "-C",
        repo_path.to_string_lossy().as_ref(),
        "fetch",
        "--quiet",
        "origin",
    ]);
    // A sign-in refusal is matched by `clone::SignInRefusal::read` in git's and
    // ssh's words, so they must not be translated.
    command.env("LC_ALL", "C");
    command
}

/// Run one `git fetch origin` in `repo_path`, stopped at `timeout`: the fetch
/// runs in a process group of its own and the whole group is killed at the
/// bound, so a transport helper cannot outlive it, and it never prompts on dux's
/// terminal. A [`SignInRefused`] means origin refused a background fetch.
pub(crate) fn fetch_origin_bounded(
    repo_path: &Path,
    timeout: std::time::Duration,
    started_by: StartedBy,
) -> Result<()> {
    use std::io::Read as _;

    let mut child = fetch_origin_command(repo_path, started_by)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to run git fetch in {}", repo_path.display()))?;
    // Drained on its own thread so a chatty stderr cannot stall the fetch into a
    // false timeout, and handed back with a bound so an escaped helper cannot hold us.
    let mut stderr_pipe = child.stderr.take();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_string(&mut text);
        }
        let _ = stderr_tx.send(text);
    });
    let drain = || {
        stderr_rx
            .recv_timeout(crate::bounded_command::DEFAULT_READER_DRAIN)
            .unwrap_or_default()
    };
    let deadline = std::time::Instant::now() + timeout;
    // The group, not just git: `bounded_command` stops only its child, and a
    // fetch's transport helper is exactly what hangs.
    let stop = |child: &mut std::process::Child| {
        if let Some(group) = rustix::process::Pid::from_raw(child.id().cast_signed()) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            // A wait that failed leaves the fetch running, so it is stopped and
            // reaped exactly as at the deadline.
            Err(error) => {
                stop(&mut child);
                let _ = drain();
                return Err(error.into());
            }
        }
        if std::time::Instant::now() >= deadline {
            stop(&mut child);
            let _ = drain();
            return Err(FetchTimedOut { timeout }.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let stderr = drain();
    if !status.success() {
        if started_by == StartedBy::Background
            && let Some(refused) = SignInRefused::read(&stderr)
        {
            return Err(refused.into());
        }
        return Err(crate::command_output::CommandFailed::new(
            format!("git fetch origin failed in {}", repo_path.display()),
            repo_path,
            &stderr,
        )
        .into());
    }
    Ok(())
}

/// How much of a branch exists only on this machine, and whether there was
/// anywhere for it to have been pushed to: the count alone reads as an
/// accusation when no remote-tracking ref exists to exclude anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct UnpushedCommits {
    /// How many commits on the branch no remote-tracking ref holds.
    pub count: u32,
    /// Whether `refs/remotes/` holds anything, which is what `--not --remotes`
    /// excludes; a configured remote never fetched excludes nothing either.
    pub has_remote_refs: bool,
}

/// Whether the repository has any remote-tracking refs at all: `for-each-ref`
/// prints nothing for an empty namespace, so no output is the whole answer.
///
/// # Errors
///
/// When git could not be run, did not answer in time or failed: no answer
/// that there is no remote.
pub(crate) fn has_remote_tracking_refs(repo_path: &Path) -> Result<bool> {
    let output = read_output(git_program().args([
        "-C",
        repo_path.to_string_lossy().as_ref(),
        "for-each-ref",
        "--count=1",
        "--format=%(refname)",
        "refs/remotes/",
    ]))?;
    if !output.status.success() {
        return Err(git_failed(
            "git for-each-ref failed",
            repo_path,
            &output.stderr,
        ));
    }
    Ok(!output.stdout.is_empty())
}

/// How many commits on `branches` are reachable from no remote-tracking ref,
/// i.e. how much work on them exists only on this machine, the union of them all
/// counted once per commit.
///
/// `--not --remotes` excludes every remote-tracking ref, so a repository with no
/// remotes counts its whole history: there is nowhere for it to have been pushed.
/// Each branch is passed fully qualified, so none can be read as an option.
///
/// # Errors
///
/// Fails when git cannot be run, `rev-list` fails, or it prints something other than a count.
pub fn unpushed_commit_count(repo_path: &Path, branches: &[&str]) -> Result<UnpushedCommits> {
    let revisions: Vec<String> = branches
        .iter()
        .map(|branch| format!("refs/heads/{branch}"))
        .collect();
    count_unpushed(repo_path, &revisions)
}

/// How many commits reachable from `oids` are reachable from no remote-tracking
/// ref and from none of the `keep` branches: what deleting the pinned branches
/// loses, counted from the commits themselves rather than where names point now.
///
/// # Errors
///
/// Fails when git cannot be run, `rev-list` fails, or it prints something other than a count.
pub fn unpushed_commits_at(
    repo_path: &Path,
    oids: &[&str],
    keep: &[&str],
) -> Result<UnpushedCommits> {
    let mut revisions: Vec<String> = oids.iter().map(|oid| (*oid).to_string()).collect();
    if !revisions.is_empty() {
        revisions.extend(keep.iter().map(|branch| format!("^refs/heads/{branch}")));
    }
    count_unpushed(repo_path, &revisions)
}

#[cfg(test)]
thread_local! {
    /// What a test has [`count_unpushed`] do on this thread between its read
    /// of the commits and its read of whether there is a remote.
    static BETWEEN_COUNT_READS: std::cell::Cell<Option<fn()>> =
        const { std::cell::Cell::new(None) };
}

fn count_unpushed(repo_path: &Path, revisions: &[String]) -> Result<UnpushedCommits> {
    // No branches means nothing would be deleted, so nothing is at risk; git
    // refuses an empty revision list and an error would answer an unasked question.
    if revisions.is_empty() {
        return Ok(UnpushedCommits {
            count: 0,
            has_remote_refs: has_remote_tracking_refs(repo_path)?,
        });
    }
    let repo = repo_path.to_string_lossy();
    let mut args: Vec<String> = vec![
        "-C".to_string(),
        repo.to_string(),
        "rev-list".to_string(),
        "--count".to_string(),
    ];
    args.extend(revisions.iter().cloned());
    args.push("--not".to_string());
    args.push("--remotes".to_string());
    args.push("--".to_string());
    let output = read_output(git_program().args(&args))?;
    // The caller names the branches; the error says only what git said.
    if !output.status.success() {
        return Err(if stderr_said(&output.stderr).is_empty() {
            anyhow!("git rev-list failed ({})", output.status)
        } else {
            git_failed("git rev-list failed", repo_path, &output.stderr)
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let count = text
        .trim()
        .parse::<u32>()
        .map_err(|_| anyhow!("git rev-list printed an unexpected count: {}", text.trim()))?;
    #[cfg(test)]
    if let Some(between) = BETWEEN_COUNT_READS.get() {
        between();
    }
    Ok(UnpushedCommits {
        count,
        has_remote_refs: has_remote_tracking_refs(repo_path)?,
    })
}

/// Why [`unpushed_commit_count`] could not answer, short enough to sit inside a
/// sentence: git's first `fatal:` or `error:` line, else all it said without
/// advice, else the error itself; cut like a command's output, with no closing
/// full stop.
pub fn unpushed_count_failure_reason(err: &anyhow::Error) -> String {
    let said = unpushed_count_failure_text(err);
    if let Some(failed) = err
        .chain()
        .find_map(|layer| layer.downcast_ref::<crate::command_output::CommandFailed>())
        && said != failed.output()
    {
        failed.log_whole();
    }
    said
}

/// [`unpushed_count_failure_reason`] with nothing written to dux.log, for a caller
/// that has the whole output there already.
pub fn unpushed_count_failure_text(err: &anyhow::Error) -> String {
    use crate::command_output::{CommandFailed, for_status};
    let Some(failed) = err
        .chain()
        .find_map(|layer| layer.downcast_ref::<CommandFailed>())
    else {
        return for_status(&err.to_string());
    };
    let output = failed.output();
    for_status(
        output
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("fatal:") || line.starts_with("error:"))
            .unwrap_or(output),
    )
}

/// How many commits branch `have` has that branch `want` lacks, compared
/// directly so the answer does not depend on what this clone last fetched.
///
/// Callers run it off the UI thread; each branch is passed fully qualified, so
/// neither can be read as an option, and the trailing `--` pins the pathspec.
pub(crate) fn commits_missing_from(repo_path: &Path, have: &str, want: &str) -> Result<u32> {
    let have_ref = format!("refs/heads/{have}");
    let want_ref = format!("refs/heads/{want}");
    let text = run_git_capture(
        repo_path,
        &["rev-list", "--count", &have_ref, "--not", &want_ref, "--"],
        crate::prose::Prose::new()
            .text("count the commits ")
            .quoted(have)
            .text(" has and ")
            .quoted(want)
            .text(" lacks"),
    )?;
    text.parse::<u32>()
        .map_err(|_| anyhow!("git rev-list printed an unexpected count: {text}"))
}

/// Whether branch `ancestor` is an ancestor of branch `descendant` (a branch
/// counts as its own ancestor), answered by `merge-base --is-ancestor` exit
/// status alone; anything but 0 or 1 is an error.
///
/// Callers run it off the UI thread; both branches are fully qualified and the
/// trailing `--` pins the pathspec boundary.
pub(crate) fn branch_is_ancestor(
    repo_path: &Path,
    ancestor: &str,
    descendant: &str,
) -> Result<bool> {
    let ancestor_ref = format!("refs/heads/{ancestor}");
    let descendant_ref = format!("refs/heads/{descendant}");
    let out = git_program()
        .arg("-C")
        .arg(repo_path)
        .args([
            "merge-base",
            "--is-ancestor",
            &ancestor_ref,
            &descendant_ref,
            "--",
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| named(ancestor_question(ancestor, descendant, repo_path)))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_failed(
            ancestor_question(ancestor, descendant, repo_path),
            repo_path,
            &out.stderr,
        )),
    }
}

/// `failed to ask whether {ancestor} is an ancestor of {descendant} for {repo}`.
fn ancestor_question(ancestor: &str, descendant: &str, repo_path: &Path) -> crate::prose::Prose {
    failed_to(
        &crate::prose::Prose::new()
            .text("ask whether ")
            .quoted(ancestor)
            .text(" is an ancestor of ")
            .quoted(descendant),
        repo_path,
    )
}

/// Whether the commit named by `commit` is in the history of local branch
/// `branch` (the tip counts); every doubt is a no, so the caller adopts on a yes.
///
/// Callers run it off the UI thread.
pub(crate) fn commit_is_in_branch_history(repo_path: &Path, commit: &str, branch: &str) -> bool {
    branch_contains_commit(repo_path, commit, branch).unwrap_or(false)
}

/// Whether the local branch `branch` contains the commit named by `commit`: the
/// commit is the branch's tip or behind it. Yes and no are answers, anything
/// else is an error, so a caller can tell "does not contain it" from "could not
/// check": a malformed id, a missing commit, a missing branch, or git failing.
///
/// Callers run it off the UI thread; the branch is fully qualified and the
/// trailing `--` pins the pathspec boundary.
pub(crate) fn branch_contains_commit(repo_path: &Path, commit: &str, branch: &str) -> Result<bool> {
    let is_object_id =
        matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if !is_object_id {
        // quote-ok: a commit id is not a listed kind of name.
        return Err(anyhow!("\"{commit}\" is not a full commit id"));
    }
    let branch_ref = format!("refs/heads/{branch}");
    let out = git_program()
        .arg("-C")
        .arg(repo_path)
        .args(["merge-base", "--is-ancestor", commit, &branch_ref, "--"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            named(failed_to(
                &crate::prose::Prose::new()
                    .text("ask whether ")
                    .quoted(branch)
                    .text(format!(" contains {commit}")),
                repo_path,
            ))
        })?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_failed(
            crate::prose::Prose::new()
                .text("git could not tell whether ")
                .quoted(branch)
                .text(format!(" contains {commit}")),
            repo_path,
            &out.stderr,
        )),
    }
}

/// Whether the commit `ancestor` is in the history of `descendant` (a commit
/// counts as its own ancestor). Both must be full object ids, and a commit this
/// clone does not have is a no: an unanswerable question proves nothing.
pub(crate) fn commit_is_ancestor_of(repo_path: &Path, ancestor: &str, descendant: &str) -> bool {
    if !is_object_id(ancestor) || !is_object_id(descendant) {
        return false;
    }
    git_program()
        .arg("-C")
        .arg(repo_path)
        .args(["merge-base", "--is-ancestor", ancestor, descendant, "--"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.code() == Some(0))
}

fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The commit local branch `branch` points at now. The branch is passed fully
/// qualified, so a dash-leading name is a ref and not an option.
pub(crate) fn branch_tip(repo_path: &Path, branch: &str) -> Result<String> {
    let branch_ref = format!("refs/heads/{branch}");
    run_git_capture(
        repo_path,
        &["rev-parse", "--verify", "--end-of-options", &branch_ref],
        crate::prose::Prose::new()
            .text("read the tip of branch ")
            .quoted(branch),
    )
}

/// Whether `commit`, a full object id, is a commit this repository has. Reads
/// only; nothing is fetched.
pub(crate) fn commit_is_present(repo_path: &Path, commit: &str) -> bool {
    is_object_id(commit)
        && git_program()
            .arg("-C")
            .arg(repo_path)
            .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|out| out.status.success())
}

/// The tip of local branch `branch` when it is strictly BEHIND `commit`, so
/// moving it to `commit` loses no work; `None` for at the commit, ahead, or
/// diverged.
///
/// Errors when git cannot answer, so a caller can tell "not behind" from
/// "could not check"; callers run it off the UI thread.
pub(crate) fn branch_behind_commit(
    repo_path: &Path,
    branch: &str,
    commit: &str,
) -> Result<Option<String>> {
    if !is_object_id(commit) {
        // quote-ok: a commit id is not a listed kind of name.
        return Err(anyhow!("\"{commit}\" is not a full commit id"));
    }
    let tip = branch_tip(repo_path, branch)?;
    if tip == commit {
        return Ok(None);
    }
    let out = git_program()
        .arg("-C")
        .arg(repo_path)
        .args(["merge-base", "--is-ancestor", &tip, commit, "--"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            named(failed_to(
                &crate::prose::Prose::new()
                    .text("ask whether ")
                    .quoted(branch)
                    .text(format!(" is behind {commit}")),
                repo_path,
            ))
        })?;
    match out.status.code() {
        Some(0) => Ok(Some(tip)),
        Some(1) => Ok(None),
        _ => Err(git_failed(
            crate::prose::Prose::new()
                .text("git could not tell whether ")
                .quoted(branch)
                .text(format!(" is behind {commit}")),
            repo_path,
            &out.stderr,
        )),
    }
}

/// `git <args>` inside the worktree `worktree` with no hooks, no submodule
/// recursion and no auto-maintenance, so the user's config cannot change it.
fn worktree_git(worktree: &Path, args: &[&str]) -> Command {
    let mut command = git_without_auto_maintenance();
    command
        .args([
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ])
        .arg(worktree)
        .args(args);
    command
}

/// Whether the commit `commit` is in what `worktree` has checked out now;
/// `merge-base --is-ancestor` exit status, so a missing commit is an error.
pub(crate) fn worktree_head_contains(worktree: &Path, commit: &str) -> Result<bool> {
    if !is_object_id(commit) {
        // quote-ok: a commit id is not a listed kind of name.
        return Err(anyhow!("\"{commit}\" is not a full commit id"));
    }
    let out = worktree_git(
        worktree,
        &["merge-base", "--is-ancestor", commit, "HEAD", "--"],
    )
    .stdin(Stdio::null())
    .output()
    .with_context(|| format!("failed to inspect {}", worktree.display()))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_failed(
            format!(
                "git could not tell whether {} holds {commit}",
                worktree.display()
            ),
            worktree,
            &out.stderr,
        )),
    }
}

/// Fast-forward what `worktree` has checked out to `commit`, files and index
/// with it, and confirm it got there: `reset --keep` consults no user config and
/// refuses to overwrite a local change rather than losing it.
pub(crate) fn fast_forward_worktree(worktree: &Path, commit: &str) -> Result<()> {
    if !is_object_id(commit) {
        return Err(anyhow!("a branch moves to a full commit id only"));
    }
    let head = head_commit(worktree)?;
    let descends = worktree_git(
        worktree,
        &["merge-base", "--is-ancestor", &head, commit, "--"],
    )
    .stdin(Stdio::null())
    .output()
    .with_context(|| format!("failed to inspect {}", worktree.display()))?;
    if descends.status.code() != Some(0) {
        return Err(anyhow!(
            "{commit} is not a fast-forward of {} at {head}",
            worktree.display()
        ));
    }
    // `--` after the id so a file named like it cannot make the argument
    // ambiguous; the worktree is a fresh create, so only an index lock can wait.
    let lock = IndexLockWait::before_change(worktree);
    let out = worktree_git(worktree, &["reset", "--keep", "--quiet", commit, "--"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to fast-forward {}", worktree.display()))?;
    if !out.status.success() {
        return Err(lock.explain(
            git_failure("git reset --keep", worktree, &out),
            &out,
            Some(worktree),
        ));
    }
    let now = head_commit(worktree)?;
    if now != commit {
        return Err(anyhow!(
            "{} is at {now} after the move, not at {commit}",
            worktree.display()
        ));
    }
    Ok(())
}

/// Put what `worktree` has checked out back from `from` to `to`
/// ([`fast_forward_worktree`] undone), refused unless it is still at `from`.
pub(crate) fn rewind_worktree(worktree: &Path, from: &str, to: &str) -> Result<()> {
    if !is_object_id(to) {
        return Err(anyhow!("a branch moves to a full commit id only"));
    }
    let head = head_commit(worktree)?;
    if head != from {
        return Err(anyhow!(
            "{} is at {head}, not at {from}, so it was left alone",
            worktree.display()
        ));
    }
    // Undoing a create that failed, so no session holds a lane here either.
    let lock = IndexLockWait::before_change(worktree);
    let out = worktree_git(worktree, &["reset", "--hard", "--quiet", to, "--"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to rewind {}", worktree.display()))?;
    if !out.status.success() {
        return Err(lock.explain(
            git_failure("git reset --hard", worktree, &out),
            &out,
            Some(worktree),
        ));
    }
    Ok(())
}

/// Move local branch `branch` from `old_tip` to `commit` without touching any
/// checkout; the old value is passed so a branch that moved since is refused.
/// The caller has checked `old_tip` is behind and no worktree holds the branch.
pub(crate) fn fast_forward_branch(
    repo_path: &Path,
    branch: &str,
    old_tip: &str,
    commit: &str,
) -> Result<()> {
    if !is_object_id(old_tip) || !is_object_id(commit) {
        return Err(anyhow!("a branch moves between full commit ids only"));
    }
    let branch_ref = format!("refs/heads/{branch}");
    let out = git_program()
        .arg("-C")
        .arg(repo_path)
        .args([
            "update-ref",
            "-m",
            "dux: move forward to the pull request's latest commit",
            "--",
            &branch_ref,
            commit,
            old_tip,
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            named(
                crate::prose::Prose::new()
                    .text("failed to move branch ")
                    .quoted(branch)
                    .text(format!(" forward in {}", repo_path.display())),
            )
        })?;
    if !out.status.success() {
        return Err(git_failed(
            crate::prose::Prose::new()
                .text("git did not move branch ")
                .quoted(branch)
                .text(" forward"),
            repo_path,
            &out.stderr,
        ));
    }
    Ok(())
}

/// Whether any local or `origin` remote-tracking branch lives BELOW `name`
/// (`<name>/x`), because git stores refs as paths and refuses the shorter name
/// while one exists, though no branch is called `name` itself.
///
/// Callers run it off the UI thread; the patterns are fully qualified and follow `--`.
pub(crate) fn refs_exist_below(repo_path: &Path, name: &str) -> Result<bool> {
    let local = format!("refs/heads/{name}/");
    let remote = format!("refs/remotes/origin/{name}/");
    let text = run_git_capture(
        repo_path,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "--",
            &local,
            &remote,
        ],
        crate::prose::Prose::new()
            .text("list the branches below ")
            .quoted(name),
    )?;
    Ok(!text.is_empty())
}

/// A worktree that keeps a branch from being checked out anywhere else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchHolder {
    /// The worktree holding the branch.
    pub worktree: GitWorktree,
    /// The worktree is the folder the caller asked about, compared canonically:
    /// the repository's own folder for an ordinary project, or a linked worktree.
    pub(crate) is_project_folder: bool,
}

/// The worktree that reserves branch `name`, by the rules git applies before it
/// refuses `git worktree add` with "is already used by worktree".
///
/// A detached worktree in a rebase or bisect that started from the branch also
/// reserves it, read from the worktree's admin directory so a prunable one still
/// counts; `repo_path` is the project's own folder, and the holder is flagged
/// when it is that path.
///
/// Callers run it off the UI thread.
pub(crate) fn worktree_holding_branch(
    repo_path: &Path,
    name: &str,
) -> Result<Option<BranchHolder>> {
    let worktrees = list_worktrees(repo_path)?;
    if let Some(worktree) = worktrees
        .iter()
        .find(|w| w.branch_name.as_deref() == Some(name))
    {
        return Ok(Some(BranchHolder {
            worktree: worktree.clone(),
            is_project_folder: same_folder(&worktree.path, repo_path),
        }));
    }
    if !worktrees.iter().any(|w| w.detached) {
        return Ok(None);
    }
    let common_dir = PathBuf::from(run_git_capture(
        repo_path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        "find the repository's git directory",
    )?);
    let linked_admin_dirs = linked_worktree_admin_dirs(&common_dir);
    for (index, worktree) in worktrees.iter().enumerate() {
        if !worktree.detached {
            continue;
        }
        let admin_dir = if index == 0 {
            Some(common_dir.clone())
        } else {
            linked_admin_dirs
                .iter()
                .find(|(path, _)| *path == normalize_lexically(&worktree.path))
                .map(|(_, admin)| admin.clone())
        };
        if admin_dir.is_some_and(|admin| admin_dir_reserves_branch(&admin, name)) {
            return Ok(Some(BranchHolder {
                worktree: worktree.clone(),
                is_project_folder: same_folder(&worktree.path, repo_path),
            }));
        }
    }
    Ok(None)
}

/// Whether two paths name the same folder: canonical when both resolve, else
/// lexically, so a worktree whose folder is gone is still compared.
pub(crate) fn same_folder(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => normalize_lexically(a) == normalize_lexically(b),
    }
}

/// Every linked worktree's admin directory under `<common dir>/worktrees/`, keyed
/// by the worktree folder its `gitdir` points at, resolved against the directory
/// when the file holds a relative path (git's `worktree.useRelativePaths`).
fn linked_worktree_admin_dirs(common_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let Ok(entries) = fs::read_dir(common_dir.join("worktrees")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let admin = entry.path();
            let recorded = fs::read_to_string(admin.join("gitdir")).ok()?;
            let dot_git = admin.join(recorded.trim_end_matches(['\n', '\r']));
            let folder = normalize_lexically(&dot_git).parent()?.to_path_buf();
            Some((folder, admin))
        })
        .collect()
}

/// Resolve `.` and `..` components without touching the filesystem, so a path
/// to a folder that no longer exists can still be compared.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether a detached worktree's admin directory records a rebase or bisect
/// that started from branch `name`: git writes `refs/heads/<name>` in
/// `head-name` and the plain name in `BISECT_START`, and both spellings count.
fn admin_dir_reserves_branch(admin_dir: &Path, name: &str) -> bool {
    let full = format!("refs/heads/{name}");
    [
        admin_dir.join("rebase-merge").join("head-name"),
        admin_dir.join("rebase-apply").join("head-name"),
        admin_dir.join("BISECT_START"),
    ]
    .iter()
    .filter_map(|file| fs::read_to_string(file).ok())
    .any(|recorded| {
        let recorded = recorded.trim_end_matches(['\n', '\r']);
        recorded == full || recorded == name
    })
}

fn ref_exists(repo_path: &Path, ref_name: &str) -> bool {
    let repo = repo_path.to_string_lossy();
    git_program()
        .args([
            "-C",
            repo.as_ref(),
            "rev-parse",
            "--verify",
            "--quiet",
            ref_name,
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Where [`create_worktree_existing_branch`] puts the worktree for `branch_name`
/// of project `project_name`, named by [`agent_folder_name`]; only for a create.
pub(crate) fn managed_worktree_path(
    worktrees_root: &Path,
    project_name: &str,
    branch_name: &str,
) -> PathBuf {
    worktrees_root
        .join(project_name)
        .join(agent_folder_name(branch_name))
}

/// Creates a worktree that checks out an existing branch (no `-b`); a branch
/// that exists only as a remote tracking ref gets a local branch tracking it.
///
/// # Errors
///
/// Fails when the worktree's folder cannot be created or `git worktree add` fails.
pub fn create_worktree_existing_branch(
    repo_path: &Path,
    worktrees_root: &Path,
    project_name: &str,
    branch_name: &str,
) -> Result<(String, PathBuf)> {
    create_worktree_existing_branch_claimed(
        repo_path,
        worktrees_root,
        project_name,
        branch_name,
        &|_| Ok(()),
    )
}

/// [`create_worktree_existing_branch`], calling `claim` with the worktree's
/// path before `git worktree add` runs, so a removal claimed on that path
/// refuses the create; an `Err` from `claim` stops the create with nothing made.
pub(crate) fn create_worktree_existing_branch_claimed(
    repo_path: &Path,
    worktrees_root: &Path,
    project_name: &str,
    branch_name: &str,
    claim: &dyn Fn(&Path) -> Result<()>,
) -> Result<(String, PathBuf)> {
    let worktree_path = managed_worktree_path(worktrees_root, project_name, branch_name);
    claim(&worktree_path)?;
    fs::create_dir_all(worktrees_root.join(project_name))?;
    let canonical = add_worktree_existing_branch_at(repo_path, &worktree_path, branch_name)?;
    Ok((branch_name.to_string(), canonical))
}

/// Check an existing branch out as a worktree at an EXACT path, the path-taking
/// half of [`create_worktree_existing_branch`].
///
/// The `--` separator makes git read the name as a REF, but git still declines
/// to ATTACH a dash-leading one, measured on git 2.55:
///
/// ```text
/// $ git worktree add ../wt -- --force
/// Preparing worktree (detached HEAD 3427328)
/// ```
///
/// Exit 0, right commit, wrong HEAD: the DWIM that turns a commit-ish into a
/// checked-out branch fires only for a plain name, so the branch is attached in
/// a second step, `git switch -- <name>`.
pub(crate) fn add_worktree_existing_branch_at(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
) -> Result<PathBuf> {
    if let Some(parent) = worktree_path.parent() {
        fs::create_dir_all(parent)?;
    }
    add_readable_worktree(repo_path, worktree_path, branch_name)?;
    // Attach the branch the add left detached. Gated on the local ref so a
    // commit-ish naming a tag keeps checking out detached, as it does today.
    let attached = current_branch_opt(worktree_path).unwrap_or(None);
    if attached.as_deref() != Some(branch_name) && local_branch_exists(repo_path, branch_name) {
        // The add created this checkout a moment ago, so no folder in it can
        // hold anything dux knows about yet; the move check has nothing to ask.
        run_switch(worktree_path, branch_name)?;
    }
    Ok(worktree_path
        .canonicalize()
        .unwrap_or_else(|_| worktree_path.to_path_buf()))
}

/// One worktree registration, as `git worktree list --porcelain -z` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorktreeRegistration {
    /// The directory git has this worktree registered at.
    pub path: PathBuf,
    /// git's own verdict that the directory behind this registration is gone.
    pub(crate) prunable: bool,
    /// The registration is locked (`git worktree lock`): git never calls a
    /// locked worktree prunable, even with its directory gone.
    pub locked: bool,
}

/// Parse `git worktree list --porcelain -z` output into registrations; `-z`
/// because plain porcelain separates records with a blank line, which a worktree
/// path containing a newline forges, while a NUL cannot be.
pub(crate) fn parse_worktree_registrations(output: &[u8]) -> Vec<WorktreeRegistration> {
    let mut registrations = Vec::new();
    let mut current: Option<WorktreeRegistration> = None;
    for field in output.split(|byte| *byte == 0) {
        if field.is_empty() {
            if let Some(done) = current.take() {
                registrations.push(done);
            }
            continue;
        }
        if let Some(path) = field.strip_prefix(b"worktree ") {
            if let Some(done) = current.take() {
                registrations.push(done);
            }
            current = Some(WorktreeRegistration {
                path: PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())),
                prunable: false,
                locked: false,
            });
        } else if (field == b"prunable" || field.starts_with(b"prunable "))
            && let Some(entry) = current.as_mut()
        {
            entry.prunable = true;
        } else if (field == b"locked" || field.starts_with(b"locked "))
            && let Some(entry) = current.as_mut()
        {
            entry.locked = true;
        }
    }
    if let Some(done) = current.take() {
        registrations.push(done);
    }
    registrations
}

/// Forget the registration of ONE worktree whose directory is already gone,
/// because git refuses to re-add a path whose directory was deleted and still
/// holds the branch as checked out.
///
/// Deliberately not `git worktree prune`, which is repository-wide and measured
/// on git 2.55 to remove a sibling's registration whose directory was merely
/// renamed away; only a registration git calls prunable, or a locked one whose
/// directory is gone, is removed by name.
pub(crate) fn forget_missing_worktree_registration(
    repo_path: &Path,
    worktree_path: &Path,
) -> Result<()> {
    let repo = repo_path.to_string_lossy();
    let listed = git_program()
        .args(["-C", repo.as_ref(), "worktree", "list", "--porcelain", "-z"])
        .output()
        .with_context(|| format!("failed to list worktrees for {}", repo_path.display()))?;
    if !listed.status.success() {
        return Err(git_failed(
            "git worktree list failed",
            repo_path,
            &listed.stderr,
        ));
    }
    let Some(target) = parse_worktree_registrations(&listed.stdout)
        .into_iter()
        .find(|entry| same_worktree_path(&entry.path, worktree_path))
    else {
        // Nothing registered here, so nothing to forget and the add below is
        // free to run.
        return Ok(());
    };
    // A locked registration is never called prunable, so its directory is checked
    // here without following a link (measured on git 2.53: a locked worktree whose
    // directory is deleted lists as `locked` only, removed only by a doubled `--force`).
    let gone_but_locked = target.locked && std::fs::symlink_metadata(&target.path).is_err();
    if !target.prunable && !gone_but_locked {
        return Err(anyhow!(
            "git still has a working copy registered at {}, so dux left the registration alone \
             rather than removing a directory that is in use.",
            target.path.display()
        ));
    }
    let path = target.path.to_string_lossy();
    let mut command = git_program();
    command.args(["-C", repo.as_ref(), "worktree", "remove", "--force"]);
    if gone_but_locked {
        command.arg("--force");
    }
    let output = command
        .args(["--", path.as_ref()])
        .output()
        .with_context(|| {
            format!(
                "failed to remove the worktree at {} in {}",
                target.path.display(),
                repo_path.display()
            )
        })?;
    if !output.status.success() {
        return Err(git_failed(
            "git worktree remove failed",
            repo_path,
            &output.stderr,
        ));
    }
    Ok(())
}

/// Whether a registered worktree path names the same directory dux asks about:
/// a plain comparison, then one that canonicalizes the PARENT, because the
/// directory is gone while a symlinked ancestor can still differ.
fn same_worktree_path(registered: &Path, target: &Path) -> bool {
    if registered == target {
        return true;
    }
    let resolved = |path: &Path| {
        let parent = path.parent()?.canonicalize().ok()?;
        Some(parent.join(path.file_name()?))
    };
    match (resolved(registered), resolved(target)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Fetches pull request `pr_number`'s head from `origin` into local branch
/// `branch_name`, stopped at `timeout` (`[git] network_timeout_seconds`).
///
/// # Errors
///
/// Fails when git cannot be run, the fetch fails, or it outlives `timeout`.
pub fn fetch_pull_request_head(
    repo_path: &Path,
    pr_number: u64,
    branch_name: &str,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<()> {
    let refspec = format!("pull/{pr_number}/head:refs/heads/{branch_name}");
    let output = network_git(
        repo_path,
        &["fetch", "origin", &refspec],
        "git fetch",
        timeout,
        started_by,
    )?;
    if !output.status.success() {
        return Err(network_failure("git fetch", repo_path, &output));
    }
    Ok(())
}

/// Fetch the pull request's head into a ref only dux writes and return its
/// object id, deleting the ref again before returning.
///
/// One create runs at a time, so two calls never share the ref; callers run it
/// off the UI thread, and the fetch is stopped at `timeout` when it is `Some`.
pub(crate) fn fetch_pull_request_head_commit(
    repo_path: &Path,
    pr_number: u64,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<String> {
    let repo = repo_path.to_string_lossy();
    let check_ref = format!("refs/dux/pull-request-check/{pr_number}");
    let refspec = format!("+pull/{pr_number}/head:{check_ref}");
    let fetched = network_git(
        repo_path,
        &["fetch", "origin", &refspec],
        "git fetch",
        timeout,
        started_by,
    );
    let commit = match fetched {
        Err(err) => Err(err),
        Ok(output) if !output.status.success() => {
            Err(network_failure("git fetch", repo_path, &output))
        }
        Ok(_) => run_git_capture(
            repo_path,
            &["rev-parse", "--verify", "--end-of-options", &check_ref],
            "read the fetched pull request head",
        ),
    };
    // A fetch may write the ref and then fail, so the ref goes on every path.
    let deleted = git_program()
        .args(["-C", repo.as_ref(), "update-ref", "-d", &check_ref])
        .stdin(Stdio::null())
        .output();
    match deleted {
        Ok(out) if out.status.success() => {}
        Ok(out) => crate::logger::warn(&format!(
            "could not delete {check_ref} in {}: {}",
            repo_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(err) => crate::logger::warn(&format!(
            "could not delete {check_ref} in {}: {err}",
            repo_path.display()
        )),
    }
    commit
}

/// Creates a branch from `start_point` (HEAD when `None`) and checks it out as a
/// new worktree under `worktrees_root`, returning the branch name and canonical
/// path; `custom_name` names the branch, else a random name is generated.
///
/// # Errors
///
/// Fails when the folder cannot be created, the name is invalid or taken, the
/// start point names nothing, or `git worktree add` fails.
pub fn create_worktree_from_start_point(
    repo_path: &Path,
    worktrees_root: &Path,
    project_name: &str,
    start_point: Option<&str>,
    custom_name: Option<&str>,
) -> Result<(String, PathBuf)> {
    create_worktree_from_start_point_claimed(
        repo_path,
        worktrees_root,
        project_name,
        start_point,
        custom_name,
        &|_| Ok(()),
    )
}

/// [`create_worktree_from_start_point`], calling `claim` with the worktree's
/// path before `git worktree add`; see [`create_worktree_existing_branch_claimed`].
pub(crate) fn create_worktree_from_start_point_claimed(
    repo_path: &Path,
    worktrees_root: &Path,
    project_name: &str,
    start_point: Option<&str>,
    custom_name: Option<&str>,
    claim: &dyn Fn(&Path) -> Result<()>,
) -> Result<(String, PathBuf)> {
    let branch_name = custom_name.map_or_else(docker_style_name, std::string::ToString::to_string);
    let worktree_path = managed_worktree_path(worktrees_root, project_name, &branch_name);
    claim(&worktree_path)?;
    fs::create_dir_all(worktrees_root.join(project_name))?;
    let canonical =
        add_worktree_new_branch_at(repo_path, &worktree_path, &branch_name, start_point)?;
    Ok((branch_name, canonical))
}

/// Create a branch and check it out as a worktree at an EXACT path, the
/// path-taking half of [`create_worktree_from_start_point`], with the branch
/// created first as an atomic create-only ref update so it is provably this
/// call's, and the worktree then only attaching it.
///
/// # Errors
///
/// Fails when the parent folder cannot be created, the name is invalid or taken,
/// the start point names nothing, or `git worktree add` fails, in which case the
/// branch it made is removed again.
pub fn add_worktree_new_branch_at(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
    start_point: Option<&str>,
) -> Result<PathBuf> {
    if let Some(parent) = worktree_path.parent() {
        fs::create_dir_all(parent)?;
    }
    // The refusal `git branch` makes before creating a branch: a dash-leading
    // name could never be attached by `worktree add`, and `HEAD` is not one.
    if branch_name.starts_with('-') || branch_name == "HEAD" {
        return Err(named_error(
            crate::prose::Prose::new()
                .quoted(branch_name)
                .text(" is not a valid branch name"),
        ));
    }
    // Resolve the start point to an object id first: the ref update takes nothing
    // else, an object id cannot be read as an option, and `--end-of-options` holds.
    let start_point = start_point.unwrap_or("HEAD");
    let start = run_git_capture(
        repo_path,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{start_point}^{{commit}}"),
        ],
        crate::prose::Prose::new()
            .text("resolve start point ")
            .quoted(start_point),
    )?;
    let refname = format!("refs/heads/{branch_name}");
    // The empty old value makes the update create-only, failing rather than moving
    // a branch that exists; the message is the one `git branch` writes to the reflog.
    run_ref_update(
        repo_path,
        &[
            "update-ref",
            "--no-deref",
            "-m",
            &format!("branch: Created from {start_point}"),
            &refname,
            &start,
            "",
        ],
    )
    .with_context(|| {
        named(
            crate::prose::Prose::new()
                .text("failed to create branch ")
                .quoted(branch_name),
        )
    })?;
    if let Err(err) = add_readable_worktree(repo_path, worktree_path, branch_name) {
        remove_branch_minted_for_failed_add(repo_path, &refname, &start);
        return Err(err);
    }
    Ok(worktree_path
        .canonicalize()
        .unwrap_or_else(|_| worktree_path.to_path_buf()))
}

/// A ref update under the same overrides as every tree-moving command
/// ([`tree_move`]): no background maintenance, no submodule recursion.
fn run_ref_update(repo_path: &Path, args: &[&str]) -> Result<()> {
    let output = git_without_auto_maintenance()
        .args(["-c", "submodule.recurse=false", "-C"])
        .arg(repo_path)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(git_failed(
            "git update-ref failed",
            repo_path,
            &output.stderr,
        ));
    }
    Ok(())
}

/// Remove the branch [`add_worktree_new_branch_at`] created once its worktree add
/// has failed for good, so a failed create leaves no branch behind.
///
/// Kept whenever there is any doubt: while any worktree has it checked out, when
/// the worktree list cannot be read, and when it no longer points at the commit
/// it was created at. `--no-deref` removes a swapped-in symbolic ref as itself.
fn remove_branch_minted_for_failed_add(repo_path: &Path, refname: &str, created_at: &str) {
    let kept = |why: String| {
        logger::warn(&format!(
            "dux kept {refname}, which it created for a worktree add that failed, because {why}"
        ));
    };
    let listed = match git_program()
        .arg("-C")
        .arg(repo_path)
        .args(["worktree", "list", "--porcelain", "-z"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(listed) if listed.status.success() => listed,
        Ok(listed) => {
            return kept(format!(
                "git worktree list failed: {}",
                stderr_said(&listed.stderr)
            ));
        }
        Err(err) => return kept(format!("git worktree list could not run: {err}")),
    };
    let checked_out = format!("branch {refname}");
    if listed
        .stdout
        .split(|byte| *byte == 0)
        .any(|field| field == checked_out.as_bytes())
    {
        return kept("a worktree has it checked out".to_string());
    }
    if let Err(err) = run_ref_update(
        repo_path,
        &["update-ref", "--no-deref", "-d", "--", refname, created_at],
    ) {
        kept(format!("{err:#}"));
    }
}

fn worktree_add_command(repo_path: &Path, worktree_path: &Path, branch: &str) -> Command {
    let mut command = tree_move(repo_path, TreeMove::WorktreeAdd);
    // `--` so the commit-ish is a REF and never an option: without it
    // `git worktree add <path> --force` obeys the flag (measured on git 2.55).
    command.arg(worktree_path).args(["--", branch]);
    // A prune-race refusal is matched by `lost_the_prune_race` in git's words,
    // so they must not be translated.
    command.env("LC_ALL", "C");
    command
}

#[cfg(test)]
type WorktreeAddFault = Box<dyn FnOnce(&mut Command) -> io::Result<std::process::Output>>;

#[cfg(test)]
thread_local! {
    /// Runs in place of the next `git worktree add` on this thread, so a test can
    /// make that one attempt lose the prune race.
    static WORKTREE_ADD_FAULT: std::cell::RefCell<Option<WorktreeAddFault>> =
        std::cell::RefCell::new(None);
}

fn run_worktree_add(mut command: Command) -> io::Result<std::process::Output> {
    #[cfg(test)]
    if let Some(fault) = WORKTREE_ADD_FAULT.with(|slot| slot.borrow_mut().take()) {
        return fault(&mut command);
    }
    command.output()
}

/// `git worktree add <path> -- <branch>`, retried ONCE when the attempt lost the
/// race against a worktree prune: since git 2.54 a detached maintenance run can
/// delete `.git/worktrees/<name>` between its creation and its `locked` file.
///
/// The add only attaches a branch that already exists, so running it again cannot
/// collide; dux deletes nothing to make room, and the retry runs only when nothing
/// is left at the target path and no registration names it.
fn add_worktree_retrying_a_pruned_admin_folder(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
    before_each_add: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    // Read before the add runs, because the prune can remove the very
    // `worktrees` folder these name.
    let admin_roots = admin_folder_roots(repo_path);
    before_each_add()?;
    let first = run_worktree_add(worktree_add_command(repo_path, worktree_path, branch))?;
    if first.status.success() {
        return Ok(());
    }
    let git_error = String::from_utf8_lossy(&first.stderr).trim().to_string();
    let failed = || git_failed("git worktree add failed", repo_path, &first.stderr);
    if !admin_roots
        .as_deref()
        .is_some_and(|roots| lost_the_prune_race(roots, &git_error))
    {
        return Err(failed());
    }
    let declined = |why: &str| {
        logger::warn(&format!(
            "git worktree add for {} lost a race with a worktree prune, and dux did not retry \
             it because {why}. git said: {git_error}",
            worktree_path.display()
        ));
    };
    if !matches!(
        fs::symlink_metadata(worktree_path),
        Err(err) if err.kind() == io::ErrorKind::NotFound
    ) {
        declined("something is still at the worktree path");
        return Err(failed());
    }
    if !matches!(registration_at(repo_path, worktree_path), Ok(false)) {
        declined("git still has a working copy registered at the worktree path");
        return Err(failed());
    }
    logger::warn(&format!(
        "git worktree add for {} lost a race with a worktree prune (most likely a background \
         git maintenance run), so dux is retrying it once. git said: {git_error}",
        worktree_path.display()
    ));
    before_each_add()?;
    let second = run_worktree_add(worktree_add_command(repo_path, worktree_path, branch))?;
    if !second.status.success() {
        return Err(git_failed(
            "git worktree add failed",
            repo_path,
            &second.stderr,
        ));
    }
    Ok(())
}

/// [`add_worktree_retrying_a_pruned_admin_folder`], then proof that git can read the
/// copy it reported as created, with ONE more add when it cannot: a prune by another
/// program can delete the admin folder after git's checkout, and the folder is removed
/// only when it is provably dux's ([`OwnedFolder`]), because dux created it empty.
fn add_readable_worktree(repo_path: &Path, worktree_path: &Path, branch: &str) -> Result<()> {
    // Every step works under the folder's canonical parent, so a symlink retargeted
    // mid-way cannot point the cleanup at another directory.
    let name = worktree_path
        .file_name()
        .ok_or_else(|| anyhow!("{} does not name a folder", worktree_path.display()))?;
    let parent = match worktree_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let parent = parent
        .canonicalize()
        .with_context(|| format!("failed to resolve {}", parent.display()))?;
    let target = parent.join(name);
    let path_was_free = matches!(
        fs::symlink_metadata(&target),
        Err(err) if err.kind() == io::ErrorKind::NotFound
    );
    let owned = add_into_owned_folder(
        repo_path,
        &parent,
        &target,
        branch,
        if path_was_free {
            AddFolder::DuxCreatesIt
        } else {
            AddFolder::AlreadyThere
        },
    )?;
    if worktree_is_readable(&target) {
        return Ok(());
    }
    let unreadable = |what_dux_did: &str| {
        anyhow!(
            "git reported the working copy at {} as created, but git cannot read it: the \
             repository's record of it was removed while it was being made, most likely by \
             another program cleaning up this repository's worktrees (a git maintenance or \
             worktree prune run) at the same time. {what_dux_did} Wait for that program to \
             finish, then try again.",
            worktree_path.display()
        )
    };
    let Some(owned) = owned else {
        return Err(unreadable(
            "The folder was already there before dux added the working copy, so git checked \
             the copy out into it and it now holds a checkout git cannot read. dux did not \
             remove it because dux did not create it, so check it before you try again.",
        ));
    };
    remove_unreadable_worktree(repo_path, &owned).map_err(|why| {
        unreadable(&format!(
            "dux did not remove the folder because {why}, so check it before you try again."
        ))
    })?;
    logger::warn(&format!(
        "git reported the working copy at {} as created but cannot read it (its admin folder \
         was removed during the add), so dux removed the folder and is adding it once more",
        worktree_path.display()
    ));
    let owned =
        add_into_owned_folder(repo_path, &parent, &target, branch, AddFolder::DuxCreatesIt)?
            .expect("an owned add always returns the folder it made");
    if worktree_is_readable(&target) {
        return Ok(());
    }
    Err(match remove_unreadable_worktree(repo_path, &owned) {
        Ok(()) => unreadable("dux tried twice and removed the folder it made both times."),
        Err(why) => unreadable(&format!(
            "dux tried twice and left the second folder in place because {why}, so check it \
             before you try again."
        )),
    })
}

/// Whether dux makes the folder a worktree add goes into, or the add finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddFolder {
    /// dux creates the empty folder first and owns it.
    DuxCreatesIt,
    /// The folder is there already (or git makes it); dux owns nothing.
    AlreadyThere,
}

/// Run the add into an empty folder dux creates first when `folder` says so, and
/// hand that folder back once the add has filled it; a failed add discards the
/// folder dux made, and a folder swapped after the add fails it untouched.
fn add_into_owned_folder(
    repo_path: &Path,
    parent: &Path,
    target: &Path,
    branch: &str,
    folder: AddFolder,
) -> Result<Option<OwnedFolder>> {
    let mut owned = None;
    let added = add_worktree_retrying_a_pruned_admin_folder(repo_path, target, branch, &mut || {
        if folder == AddFolder::DuxCreatesIt {
            owned =
                Some(OwnedFolder::create(parent, target).with_context(|| {
                    format!("failed to create the folder {}", target.display())
                })?);
        }
        Ok(())
    });
    if let Err(err) = added {
        if let Some(folder) = &owned
            && let Err(why) = remove_unreadable_worktree(repo_path, folder)
        {
            logger::warn(&format!(
                "git worktree add for {} failed, and dux left the empty folder it made for it \
                 because {why}",
                target.display()
            ));
        }
        return Err(err);
    }
    if let Some(folder) = &owned {
        folder.confirm_checkout(repo_path).map_err(|why| {
            anyhow!(
                "git reported the working copy at {} as created, but dux removed nothing there \
                 because {why}. Another program may be moving folders in {}; check that folder \
                 before you try again.",
                target.display(),
                parent.display()
            )
        })?;
    }
    Ok(owned)
}

/// Whether git, run inside `worktree_path`, finds a working copy whose top level
/// is that very folder; comparing the top level keeps an enclosing repository from
/// passing for it.
fn worktree_is_readable(worktree_path: &Path) -> bool {
    let Some(toplevel) = git_printed_path(worktree_path, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    match (toplevel.canonicalize(), worktree_path.canonicalize()) {
        (Ok(found), Ok(expected)) => found == expected,
        _ => false,
    }
}

/// The one path a git command run in `dir` prints, byte for byte: only the line
/// end comes off, because a folder name may end in a space or hold non-UTF-8
/// bytes; `None` when git fails or prints nothing.
fn git_printed_path(dir: &Path, args: &[&str]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let out = git_program()
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let printed = out.stdout.strip_suffix(b"\n").unwrap_or(&out.stdout);
    (!printed.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(printed)))
}

/// The empty folder dux created for a `worktree add` to fill, pinned by device
/// and inode so a cleanup removes that folder and nothing that later stands there.
struct OwnedFolder {
    /// The canonical folder it was made in.
    parent: PathBuf,
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl OwnedFolder {
    /// Create the folder at `path` inside the canonical `parent`, final
    /// component only, so an occupied path fails rather than being adopted.
    fn create(parent: &Path, path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        fs::create_dir(path)?;
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_dir() {
            return Err(io::Error::other(
                "the new folder was replaced as it was made",
            ));
        }
        Ok(Self {
            parent: parent.to_path_buf(),
            path: path.to_path_buf(),
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    /// Whether `path` is this folder itself: a real directory, never followed
    /// through a symlink, with the pinned device and inode.
    fn is_at(&self, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(path).is_ok_and(|meta| {
            meta.file_type().is_dir() && (meta.dev(), meta.ino()) == (self.device, self.inode)
        })
    }

    /// After the add: the path still holds this folder, its `.git` file points
    /// into this repository's admin `worktrees/`, and it is still this folder once
    /// that file has been read.
    fn confirm_checkout(&self, repo_path: &Path) -> Result<(), String> {
        let moved = || "the folder at that path is no longer the one dux made for it".to_string();
        if !self.is_at(&self.path) {
            return Err(moved());
        }
        let admin = admin_folder_named_by_dot_git(&self.path)?;
        let roots = admin_worktrees_folders(repo_path);
        if roots.is_empty() {
            return Err("git could not name this repository's own folder".to_string());
        }
        if !roots
            .iter()
            .any(|root| admin.parent() == Some(root.as_path()))
        {
            return Err("its .git file does not point at this repository".to_string());
        }
        if !self.is_at(&self.path) {
            return Err(moved());
        }
        Ok(())
    }

    /// Remove this folder by identity: rename whatever is at the path to a fresh
    /// dux-only sibling name, delete it only if it is this folder, and move
    /// anything else back, so the delete cannot reach a swapped-in folder.
    fn discard(&self) -> Result<(), String> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;
        let Some(name) = self.path.file_name() else {
            return Err("the path names no folder".to_string());
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let mut aside = std::ffi::OsString::from(".");
        aside.push(name);
        aside.push(format!(".dux-discard-{}-{nanos}", std::process::id()));
        let aside = self.parent.join(aside);
        match renameat_with(CWD, &self.path, CWD, &aside, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(err) if err == Errno::NOENT => return Ok(()),
            Err(err) => {
                return Err(format!("moving it aside failed ({})", io::Error::from(err)));
            }
        }
        if self.is_at(&aside) {
            return fs::remove_dir_all(&aside)
                .map_err(|err| format!("removing it from {} failed ({err})", aside.display()));
        }
        match renameat_with(CWD, &aside, CWD, &self.path, RenameFlags::NOREPLACE) {
            Ok(()) => Err("the folder at that path is no longer the one dux made".to_string()),
            Err(err) => Err(format!(
                "the folder at that path is no longer the one dux made, and moving it back \
                 from {} failed ({})",
                aside.display(),
                io::Error::from(err)
            )),
        }
    }
}

/// The admin folder a working copy's `.git` file names, read as raw bytes and
/// never through a symlink; a relative record is resolved against the copy.
fn admin_folder_named_by_dot_git(worktree: &Path) -> Result<PathBuf, String> {
    use std::io::Read as _;
    use std::os::unix::ffi::OsStrExt;
    let not_git_file = || "its .git entry is not the file git writes into a working copy";
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(worktree.join(".git"))
        .map_err(|_| not_git_file().to_string())?;
    if !file.metadata().is_ok_and(|meta| meta.file_type().is_file()) {
        return Err(not_git_file().to_string());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|err| format!("its .git file could not be read ({err})"))?;
    let recorded = bytes
        .strip_prefix(b"gitdir: ")
        .map(|rest| rest.strip_suffix(b"\n").unwrap_or(rest))
        .filter(|rest| !rest.is_empty())
        .ok_or_else(|| not_git_file().to_string())?;
    Ok(normalize_lexically(
        &worktree.join(std::ffi::OsStr::from_bytes(recorded)),
    ))
}

/// This repository's `<common dir>/worktrees` as git names it and, when it
/// still exists, canonical. Empty when git cannot say.
fn admin_worktrees_folders(repo_path: &Path) -> Vec<PathBuf> {
    let Some(common) = git_printed_path(
        repo_path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) else {
        return Vec::new();
    };
    let mut folders = vec![normalize_lexically(&common.join("worktrees"))];
    if let Ok(canonical) = common.canonicalize() {
        folders.push(canonical.join("worktrees"));
    }
    folders
}

/// Remove the folder dux made for an add, or say why it was left: only while git
/// has no registration for it, its parent still canonicalizes as it did, and it
/// is still the folder dux made ([`OwnedFolder::discard`]).
fn remove_unreadable_worktree(repo_path: &Path, owned: &OwnedFolder) -> Result<(), String> {
    match registration_at(repo_path, &owned.path) {
        Ok(false) => {}
        Ok(true) => return Err("git still has a working copy registered there".to_string()),
        Err(err) => {
            return Err(format!(
                "git's list of working copies could not be read ({err:#})"
            ));
        }
    }
    match owned.parent.canonicalize() {
        Ok(parent) if parent == owned.parent => {}
        Ok(_) => return Err("the folder it sits in now resolves somewhere else".to_string()),
        Err(err) => return Err(format!("the folder it sits in could not be read ({err})")),
    }
    owned.discard()
}

/// The repository's `<common dir>/worktrees/` in every form git may print it:
/// relative to the repository, absolute and canonical; `None` when git cannot
/// say, and then nothing is retried.
fn admin_folder_roots(repo_path: &Path) -> Option<Vec<String>> {
    let printed = run_git_capture(
        repo_path,
        &["rev-parse", "--git-common-dir"],
        "find the git directory",
    )
    .ok()?;
    let absolute = PathBuf::from(
        run_git_capture(
            repo_path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            "find the git directory",
        )
        .ok()?,
    );
    let mut roots = vec![
        format!("{printed}/worktrees/"),
        format!("{}/worktrees/", absolute.display()),
    ];
    if let Ok(canonical) = absolute.canonicalize() {
        roots.push(format!("{}/worktrees/", canonical.display()));
    }
    Some(roots)
}

/// Whether git's stderr reads as an add whose admin folder was taken from under
/// it: a line naming the repository's `worktrees/` in one of the ways git fails
/// on a folder that is gone, or its own "could not find created worktree". The
/// match is loose because a false one costs only a harmless retry.
fn lost_the_prune_race(admin_roots: &[String], git_error: &str) -> bool {
    const GONE: [&str; 5] = [
        "could not open '",
        "cannot open '",
        "could not create directory of '",
        "Unable to create '",
        "not a git repository",
    ];
    git_error.lines().any(|line| {
        let line = line.trim_end();
        let created_worktree_missing = ["fatal: ", "error: "].iter().any(|level| {
            line.strip_prefix(level)
                .and_then(|rest| rest.strip_prefix("could not find created worktree '"))
                .is_some_and(|rest| rest.ends_with('\''))
        });
        created_worktree_missing
            || (GONE.iter().any(|gone| line.contains(gone))
                && admin_roots.iter().any(|root| line.contains(root.as_str())))
    })
}

/// Whether git has a worktree registered at `worktree_path`.
fn registration_at(repo_path: &Path, worktree_path: &Path) -> Result<bool> {
    let listed = git_program()
        .arg("-C")
        .arg(repo_path)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
        .with_context(|| {
            format!(
                "failed to read the registration of {} in {}",
                worktree_path.display(),
                repo_path.display()
            )
        })?;
    if !listed.status.success() {
        return Err(git_failed(
            "git worktree list failed",
            repo_path,
            &listed.stderr,
        ));
    }
    Ok(parse_worktree_registrations(&listed.stdout)
        .iter()
        .any(|entry| same_worktree_path(&entry.path, worktree_path)))
}

/// The commit id HEAD points at in the repository at `repo_path`.
///
/// # Errors
///
/// Fails when git cannot be run or `git rev-parse HEAD` fails.
pub fn head_commit(repo_path: &Path) -> Result<String> {
    let output = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "rev-parse",
            "HEAD",
        ])
        .output()
        .with_context(|| format!("failed to inspect HEAD for {}", repo_path.display()))?;
    if !output.status.success() {
        return Err(git_failed(
            format!("git rev-parse HEAD failed for {}", repo_path.display()),
            repo_path,
            &output.stderr,
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// What copying a checkout's uncommitted changes into a new worktree did.
#[derive(Debug, Default)]
pub struct UncommittedCopySummary {
    /// How many files were copied.
    pub copied: usize,
    /// How many paths gone from the source were removed from the new worktree too.
    pub deleted: usize,
    /// Records skipped because the source is not a regular file or symlink:
    /// submodules, embedded repos and FIFOs, as relative paths for the user note.
    pub(crate) skipped_paths: Vec<String>,
}

#[derive(Default)]
struct UncommittedCopyPlan {
    deletions: Vec<PathBuf>,
    copies: Vec<PathBuf>,
    skipped_paths: Vec<String>,
}

/// Copies exactly what `git status --porcelain=v1 -z --untracked-files=all`
/// reports in `source` into `destination`; nothing gitignored travels.
///
/// PRECONDITION: both worktrees are at the SAME HEAD commit, which callers
/// enforce, because status deltas are relative to the HEAD commit's tree.
///
/// # Errors
///
/// Fails when either worktree cannot be resolved, the two are the same folder,
/// git status cannot be read, or a copy or deletion fails part way.
pub fn copy_uncommitted_changes(
    source: &Path,
    destination: &Path,
) -> Result<UncommittedCopySummary> {
    let source = source
        .canonicalize()
        .with_context(|| format!("failed to resolve {}", source.display()))?;
    let destination = destination
        .canonicalize()
        .with_context(|| format!("failed to resolve {}", destination.display()))?;
    if source == destination {
        return Err(anyhow!(
            "source and destination worktrees must be different"
        ));
    }

    let plan = classify_uncommitted_records(&uncommitted_status(&source)?)?;
    let mut summary = UncommittedCopySummary {
        skipped_paths: plan.skipped_paths,
        ..Default::default()
    };
    apply_uncommitted_deletions(&destination, &plan.deletions, &mut summary)?;
    apply_uncommitted_copies(&source, &destination, &plan.copies, &mut summary)?;
    Ok(summary)
}

fn uncommitted_status(source: &Path) -> Result<Vec<u8>> {
    let output = uncommitted_status_command(source).output()?;
    uncommitted_status_stdout(source, &output)
}

/// [`uncommitted_status`], stopped when git does not answer within `timeout`.
fn uncommitted_status_within(source: &Path, timeout: std::time::Duration) -> Result<Vec<u8>> {
    let output = match crate::bounded_command::run_command_with_timeout(
        uncommitted_status_command(source),
        crate::bounded_command::ChildGroup::New,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        "git",
    ) {
        crate::bounded_command::CommandOutcome::Completed(output) => output,
        crate::bounded_command::CommandOutcome::TimedOut => return Err(anyhow!("git timed out")),
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => {
            return Err(anyhow!("git could not be run: {err}"));
        }
    };
    uncommitted_status_stdout(source, &output)
}

fn uncommitted_status_command(source: &Path) -> Command {
    // Read only, so it never takes the source's index lock.
    let mut command = git_program();
    command.args([
        "--no-optional-locks",
        "-C",
        source.to_string_lossy().as_ref(),
        // Pin rename/copy detection off so every record carries exactly
        // one path (rename records are two-path and config-dependent).
        "-c",
        "status.renames=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        // Every submodule change, whatever `.gitmodules` or the config
        // says to ignore.
        "--ignore-submodules=none",
    ]);
    command
}

fn uncommitted_status_stdout(source: &Path, output: &std::process::Output) -> Result<Vec<u8>> {
    if !output.status.success() {
        return Err(git_failed("git status failed", source, &output.stderr));
    }
    Ok(output.stdout.clone())
}

fn classify_uncommitted_records(status: &[u8]) -> Result<UncommittedCopyPlan> {
    let mut plan = UncommittedCopyPlan::default();
    for record in status.split(|byte| *byte == 0) {
        classify_uncommitted_record(record, &mut plan)?;
    }
    Ok(plan)
}

fn classify_uncommitted_record(record: &[u8], plan: &mut UncommittedCopyPlan) -> Result<()> {
    if record.len() < 4 {
        return Ok(());
    }
    let index_status = char::from(record[0]);
    let worktree_status = char::from(record[1]);
    if matches!(index_status, 'R' | 'C') || matches!(worktree_status, 'R' | 'C') {
        return Err(anyhow!(
            "rename/copy detection produced a two-path record despite -c status.renames=false; this needs git >= 2.18"
        ));
    }
    let path_bytes = &record[3..];
    let relative: &Path =
        <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path_bytes).as_ref();
    if !is_safe_status_path(relative) {
        return Ok(());
    }
    if path_bytes.ends_with(b"/") {
        plan.skipped_paths
            .push(relative.to_string_lossy().trim_end_matches('/').to_string());
    } else if is_unmerged_status(index_status, worktree_status) {
        plan.copies.push(relative.to_path_buf());
    } else if worktree_status == 'D' || (index_status == 'D' && worktree_status == ' ') {
        plan.deletions.push(relative.to_path_buf());
    } else {
        plan.copies.push(relative.to_path_buf());
    }
    Ok(())
}

fn is_safe_status_path(relative: &Path) -> bool {
    let first_is_git_dir = matches!(
        relative.components().next(),
        Some(Component::Normal(name)) if name == ".git"
    );
    !relative.is_absolute()
        && !first_is_git_dir
        && !relative
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
}

fn is_unmerged_status(index_status: char, worktree_status: char) -> bool {
    index_status == 'U'
        || worktree_status == 'U'
        || (index_status == 'A' && worktree_status == 'A')
        || (index_status == 'D' && worktree_status == 'D')
}

fn apply_uncommitted_deletions(
    destination: &Path,
    deletions: &[PathBuf],
    summary: &mut UncommittedCopySummary,
) -> Result<()> {
    for relative in deletions {
        remove_path_if_exists(&destination.join(relative))?;
        summary.deleted += 1;
        prune_empty_ancestors(destination, relative);
    }
    Ok(())
}

fn apply_uncommitted_copies(
    source: &Path,
    destination: &Path,
    copies: &[PathBuf],
    summary: &mut UncommittedCopySummary,
) -> Result<()> {
    for relative in copies {
        let source_path = source.join(relative);
        let destination_path = destination.join(relative);
        let metadata = match fs::symlink_metadata(&source_path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                remove_path_if_exists(&destination_path)?;
                summary.deleted += 1;
                continue;
            }
            Err(err) => return Err(err.into()),
        };
        if !copy_carries(metadata.file_type()) {
            summary
                .skipped_paths
                .push(relative.to_string_lossy().to_string());
            continue;
        }
        ensure_destination_parents(source, destination, relative)?;
        sync_entry(&source_path, &destination_path)?;
        summary.copied += 1;
    }
    Ok(())
}

/// Best-effort removal of now-empty ancestor directories of `rel` inside
/// `destination`, stopping at the first non-empty one; errors are ignored.
fn prune_empty_ancestors(destination: &Path, rel: &Path) {
    let mut ancestor = rel.parent();
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() {
            break;
        }
        // `remove_dir` refuses to remove a non-empty directory.
        if fs::remove_dir(destination.join(dir)).is_err() {
            break;
        }
        ancestor = dir.parent();
    }
}

/// Create the missing parent directories of `rel` under `destination`, copying the
/// source directory's mode when it exists, and tolerating races.
fn ensure_destination_parents(source: &Path, destination: &Path, rel: &Path) -> Result<()> {
    let Some(parent) = rel.parent() else {
        return Ok(());
    };
    let mut prefix = PathBuf::new();
    for component in parent.components() {
        prefix.push(component);
        let destination_dir = destination.join(&prefix);
        if fs::symlink_metadata(&destination_dir).is_ok() {
            continue;
        }
        let mut builder = fs::DirBuilder::new();
        if let Ok(source_meta) = fs::symlink_metadata(source.join(&prefix))
            && source_meta.file_type().is_dir()
        {
            builder.mode(source_meta.permissions().mode());
        }
        match builder.create(&destination_dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

/// Like `remove_path`, but an already-absent path is success.
fn remove_path_if_exists(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => remove_path(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// What a worktree removal did to the branches involved. An agent's branch can
/// DRIFT, so `initial_branch` is the branch it was born on and never moves;
/// delete only the first and the birth branch survives the agent.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RemoveResult {
    /// What happened to the branch the worktree was on.
    pub branch: BranchDeletion,
    /// What happened to a DISTINCT birth branch, and `None` when there was none
    /// (the agent never drifted, or the caller passed none).
    pub initial_branch: Option<BranchDeletion>,
}

/// What `git branch -D` did to one branch: a refusal is distinct from an absent
/// branch, because a branch checked out elsewhere is refused and remains.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BranchDeletion {
    /// git deleted the branch here.
    #[default]
    Deleted,
    /// There was no such branch to delete. Not an error: somebody else already
    /// removed it, or dux was told about a branch that never existed.
    AlreadyGone,
    /// git refused, and the branch is STILL THERE. Carries git's own reason
    /// line so the message can say why rather than guessing.
    Refused {
        /// git's own reason line.
        reason: String,
    },
}

impl BranchDeletion {
    /// git's reason for refusing, or `None` when it did not refuse.
    pub(crate) fn refused_reason(&self) -> Option<&str> {
        match self {
            BranchDeletion::Refused { reason } => Some(reason),
            _ => None,
        }
    }
}

/// The recovery sentence for a branch git REFUSED to delete: what happened, git's
/// own reason, and the two ways out, shared so the TUI status line and the web
/// toast say the same thing.
pub(crate) fn branch_refusal_note(branch: &str, reason: &str) -> crate::status_text::StatusText {
    let note = |reason: String| {
        crate::prose::Prose::new()
            .text("Git refused to delete branch ")
            .quoted(branch)
            .text(format!(": {reason} Delete it yourself with "))
            .name(branch_delete_command(branch))
            .text(", or give the next agent a different name.")
    };
    crate::status_text::StatusText::from(note(clean_git_reason(reason)))
        .with_uncut(note(whole_git_reason(reason)))
}

/// The command a status tells the user to run to remove a branch by hand, as one
/// string so it can travel as one name; the branch is single-quoted because it
/// can come from a pull request somebody else opened.
pub(crate) fn branch_delete_command(branch: &str) -> String {
    format!("git branch -D {}", crate::shell_quote::single_quote(branch))
}

/// git's reason as a status shows it, cut by [`crate::command_output::for_status`]
/// and closed by one full stop; an empty reason is turned into a statement.
fn clean_git_reason(reason: &str) -> String {
    git_reason_sentence(&crate::command_output::for_status(reason))
}

/// [`clean_git_reason`] with nothing cut, for a reason that is kept.
fn whole_git_reason(reason: &str) -> String {
    git_reason_sentence(&crate::command_output::tidy(reason))
}

fn git_reason_sentence(said: &str) -> String {
    if said.is_empty() {
        return "git gave no reason.".to_string();
    }
    crate::command_output::sentence(said)
}

impl RemoveResult {
    /// Whether git refused either branch, which leaves it on disk for the user
    /// to remove by hand. The one copy of the question every surface asks.
    pub fn refused_a_branch(&self) -> bool {
        self.branch.refused_reason().is_some()
            || self
                .initial_branch
                .as_ref()
                .is_some_and(|deletion| deletion.refused_reason().is_some())
    }

    /// A sentence naming what happened to the agent's ORIGINAL branch for the
    /// status message, or `None` when it never drifted; shared so the TUI status
    /// line and the web toast say the same thing.
    pub(crate) fn initial_branch_note(
        &self,
        initial_branch: &str,
    ) -> Option<crate::status_text::StatusText> {
        match self.initial_branch.as_ref()? {
            BranchDeletion::Deleted => Some(crate::status_text![
                "Its original branch ",
                q(initial_branch),
                " was deleted too."
            ]),
            BranchDeletion::AlreadyGone => Some(crate::status_text![
                "Its original branch ",
                q(initial_branch),
                " was already gone."
            ]),
            BranchDeletion::Refused { reason } => Some(crate::status_text![
                "Its original branch ",
                q(initial_branch),
                " is still there. ",
                branch_refusal_note(initial_branch, reason)
            ]),
        }
    }
}

/// Force-delete one branch, best effort, reporting which of the three things
/// happened. `--` so the name is a REF and never an option (measured on git 2.55:
/// without it a ref named `--delete` is parsed as the flag), and a failure is
/// disambiguated with `show-ref --verify` rather than by reading git's prose.
/// A refusal is told to the person, so what git printed goes to dux.log when
/// the reason shown is shorter.
fn delete_branch_force(repo_path: &Path, branch_name: &str) -> Result<BranchDeletion> {
    let (deletion, refused) = run_branch_delete(repo_path, branch_name)?;
    if let Some(refused) = refused {
        refused.log_whole_if_shown_short();
    }
    Ok(deletion)
}

/// [`delete_branch_force`] with nothing logged, and git's refusal beside the outcome.
fn run_branch_delete(
    repo_path: &Path,
    branch_name: &str,
) -> Result<(BranchDeletion, Option<crate::command_output::CommandFailed>)> {
    let output = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "branch",
            "-D",
            "--",
            branch_name,
        ])
        .output()
        .with_context(|| {
            format!(
                "failed to force-delete branch {branch_name} in {}",
                repo_path.display()
            )
        })?;
    if output.status.success() {
        return Ok((BranchDeletion::Deleted, None));
    }
    if !branch_still_exists(repo_path, branch_name) {
        return Ok((BranchDeletion::AlreadyGone, None));
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let refused = crate::command_output::CommandFailed::new(
        format!("git branch -D {branch_name} failed"),
        repo_path,
        &said,
    );
    let reason = crate::command_output::tidy(&said);
    Ok((BranchDeletion::Refused { reason }, Some(refused)))
}

/// Force-delete a branch dux minted moments ago and then failed to build the
/// agent around: the window its worktree rollback cannot cover. The outcome is
/// discarded, because the caller is already reporting a failure.
pub(crate) fn delete_created_branch_best_effort(repo_path: &Path, branch_name: &str) {
    let _ = run_branch_delete(repo_path, branch_name);
}

/// The object id `refs/heads/<branch_name>` points at, `None` when there is no
/// such branch; the pattern is fully qualified and the answer is matched on the
/// exact ref name, because a pattern also matches the refs below it.
///
/// # Errors
///
/// Fails when git cannot be run or cannot read the repository's refs: that is
/// never "no such branch".
pub fn resolve_branch_oid(repo_path: &Path, branch_name: &str) -> Result<Option<String>> {
    let reference = format!("refs/heads/{branch_name}");
    let output = read_output(git_program().args([
        "-C",
        repo_path.to_string_lossy().as_ref(),
        "for-each-ref",
        "--format=%(objectname) %(refname)",
        &reference,
    ]))
    .with_context(|| format!("failed to resolve {reference} in {}", repo_path.display()))?;
    if !output.status.success() {
        return Err(git_failed(
            format!("git could not resolve {reference}"),
            repo_path,
            &output.stderr,
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(_, name)| *name == reference)
        .map(|(oid, _)| oid.to_string()))
}

/// What became of a branch kept with a left-over folder when the folder was
/// deleted and the user asked for the branch too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptBranchDeletion {
    /// Deleted.
    Deleted,
    /// It did not exist any more.
    AlreadyGone,
    /// It points somewhere else than when the folder was left behind, so it
    /// was kept: what is on it now is not what the user was shown.
    Moved,
    /// git refused (or another worktree has it checked out) and the branch is
    /// still there, with git's reason, or dux's.
    Refused {
        /// Why.
        reason: String,
    },
    /// No commit was recorded for it (git could not be asked when the folder
    /// was left behind), so whether it moved since cannot be known: kept.
    Unverifiable,
}

/// The worktree that has `branch_name` checked out, if any.
///
/// # Errors
///
/// Fails when git cannot list the repository's worktrees.
pub fn branch_checked_out_in(repo_path: &Path, branch_name: &str) -> Result<Option<PathBuf>> {
    Ok(list_worktrees(repo_path)?
        .into_iter()
        .find(|worktree| worktree.branch_name.as_deref() == Some(branch_name))
        .map(|worktree| worktree.path))
}

/// Delete a branch kept with a left-over folder, only while it still points at
/// its recorded commit; a branch another worktree has checked out is refused
/// first, as `git branch -D` would. `--no-deref` removes a swapped-in symbolic
/// ref as itself, and the fully qualified ref follows `--`.
///
/// # Errors
///
/// Fails when git cannot be run or cannot say where the branch points.
pub fn delete_kept_branch(repo_path: &Path, kept: &KeptBranch) -> Result<KeptBranchDeletion> {
    let Some(recorded) = kept.oid.as_deref() else {
        return Ok(KeptBranchDeletion::Unverifiable);
    };
    let Some(now) = resolve_branch_oid(repo_path, &kept.name)? else {
        return Ok(KeptBranchDeletion::AlreadyGone);
    };
    if now != recorded {
        return Ok(KeptBranchDeletion::Moved);
    }
    if let Some(holder) = branch_checked_out_in(repo_path, &kept.name)? {
        return Ok(KeptBranchDeletion::Refused {
            reason: format!(
                "it is checked out in {}",
                crate::home_path::shorten_home(&holder)
            ),
        });
    }
    let reference = format!("refs/heads/{}", kept.name);
    let output = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "update-ref",
            "--no-deref",
            "-d",
            "--",
            &reference,
            recorded,
        ])
        .output()?;
    if output.status.success() {
        return Ok(KeptBranchDeletion::Deleted);
    }
    Ok(match resolve_branch_oid(repo_path, &kept.name)? {
        None => KeptBranchDeletion::AlreadyGone,
        Some(now) if now != recorded => KeptBranchDeletion::Moved,
        Some(_) => {
            // The refusal is told to the person, so what git printed goes to
            // dux.log when the reason shown is shorter.
            crate::command_output::CommandFailed::new(
                format!("git update-ref -d {reference} failed"),
                repo_path,
                &String::from_utf8_lossy(&output.stderr),
            )
            .log_whole_if_shown_short();
            KeptBranchDeletion::Refused {
                reason: whole_git_reason(&stderr_said(&output.stderr)),
            }
        }
    })
}

/// Delete the branches a left-over folder kept, once the folder itself is gone,
/// each only while it still points at its recorded commit; best effort.
pub fn delete_kept_branches_after_folder(repo_path: &Path, leftover: &LeftoverWorktreeFolder) {
    for kept in &leftover.kept_branches {
        let _ = delete_kept_branch(repo_path, kept);
    }
}

/// Whether `refs/heads/<branch_name>` still resolves; best effort, so a git that
/// cannot answer reads as "gone".
fn branch_still_exists(repo_path: &Path, branch_name: &str) -> bool {
    git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "show-ref",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("refs/heads/{branch_name}"),
        ])
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Why a worktree removal was refused: another filesystem is mounted at or
/// inside the folder, or dux cannot tell whether one is, and `git worktree
/// remove --force` would delete everything on it. Nothing was deleted.
#[derive(Debug)]
pub(crate) struct WorktreeMounted {
    /// The worktree the removal was refused for.
    worktree: PathBuf,
    /// Where the mount is, relative to the worktree (empty for the worktree
    /// itself), when dux found one.
    mounted: Option<PathBuf>,
    /// What the search for a mount ran into, when that is why dux cannot tell
    /// whether there is one: the cause, with no trailing period. `None` when
    /// nothing said which filesystem the folders are on.
    mount_untold: Option<crate::status_text::StatusText>,
}

impl WorktreeMounted {
    /// The refusal for `worktree`, which the search for a mount kept.
    pub(crate) fn from_kept(worktree: &Path, kept: &crate::agent_folders::FolderKept) -> Self {
        Self {
            worktree: worktree.to_path_buf(),
            mounted: kept.mounted.clone(),
            mount_untold: kept.mount_trouble.then(|| kept.reason.clone()),
        }
    }

    /// The refusal as one sentence: the worktree, where the mount is (or what
    /// dux could not read to tell), and what to do about it.
    pub(crate) fn prose(&self) -> crate::prose::Prose {
        let mut prose = crate::prose::Prose::new()
            .text("The worktree at ")
            .name(crate::home_path::shorten_home(&self.worktree))
            .text(" was not removed: ");
        match &self.mounted {
            Some(at) if at.as_os_str().is_empty() => {
                prose.push_text("another filesystem is mounted on it. Unmount it and try again.");
            }
            Some(at) => {
                prose.push_text("another filesystem is mounted inside it at ");
                prose.push_name(crate::home_path::shorten_home(&self.worktree.join(at)));
                prose.push_text(". Unmount it and try again.");
            }
            None => {
                if let Some(reason) = &self.mount_untold {
                    prose = match reason.prose() {
                        Some(reason) => prose.then(reason.clone()),
                        None => prose.text(reason.message()),
                    };
                    prose.push_text(
                        ", so dux cannot tell whether another filesystem is mounted in it. Fix \
                         that and try again.",
                    );
                } else {
                    prose.push_text(
                        "dux cannot tell on this system whether another filesystem is mounted in \
                         it. Check for one mounted at or inside it, unmount it, and try again.",
                    );
                }
            }
        }
        prose
    }
}

impl std::fmt::Display for WorktreeMounted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.prose().plain())
    }
}

impl std::error::Error for WorktreeMounted {}

/// Remove a worktree from disk and from git's registry, and do NOT touch its
/// branch, the half of [`remove_worktree`] for callers not asked to delete one.
///
/// `--force` removes a worktree with uncommitted work, so every caller confirms
/// with the user first. A failure git may get past on a second try (registered
/// and still there) is a [`RemovalWorthRetrying`]; the caller retries only after
/// looking at the folder again.
///
/// # Errors
///
/// Fails when another filesystem is mounted at or inside the worktree, or dux
/// cannot tell whether one is (a [`WorktreeMounted`]), or when git cannot be run
/// or `git worktree remove` fails.
pub fn remove_worktree_keep_branch(repo_path: &Path, worktree_path: &Path) -> Result<()> {
    // git deletes every file under the folder, so a mount at or inside it is
    // found before anything there is deleted.
    if let Err(kept) = crate::agent_folders::mount_inside(worktree_path) {
        return Err(anyhow::Error::new(WorktreeMounted::from_kept(
            worktree_path,
            &kept,
        )));
    }
    let output = run_worktree_remove(repo_path, worktree_path)?;
    if output.status.success() {
        return Ok(());
    }
    if worktree_path.exists() && worktree_is_registered(repo_path, worktree_path) {
        return Err(anyhow::Error::new(RemovalWorthRetrying::new(
            worktree_path,
            &String::from_utf8_lossy(&output.stderr),
        )));
    }
    finish_failed_removal(repo_path, worktree_path, &output)
}

/// Unregister from the repository at `repo_path` the worktree at `worktree_path`, whose
/// folder is gone: only git's entry for that one worktree is deleted, and only while nothing
/// is at the path, which is looked at once more right before the entry goes.
///
/// # Errors
///
/// Fails when something is at the path, git has no worktree there whose folder is gone and
/// that it does not hold locked, has more than one, or its entry cannot be deleted.
pub fn unregister_gone_worktree(repo_path: &Path, worktree_path: &Path) -> Result<()> {
    nothing_at(worktree_path)?;
    drop_worktree_registration(repo_path, worktree_path)
}

/// `Ok` while nothing is at `worktree_path`, else the refusal to unregister the worktree there.
fn nothing_at(worktree_path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(worktree_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(anyhow!(
            "something is at {} again, so dux did not unregister the worktree",
            worktree_path.display()
        )),
        Err(err) => Err(anyhow!(
            "dux could not look at {}, so it did not unregister the worktree: {err}",
            worktree_path.display()
        )),
    }
}

/// Deletes git's own entry, under the git common directory's `worktrees` folder, for the one
/// worktree of the repository at `repo_path` whose folder git names `worktree_path` and is
/// gone, which is all `git worktree prune` deletes for it: of two entries naming that folder,
/// the one git does not hold locked; never one whose folder is there, and no other worktree.
/// Refused when something is at `worktree_path` right before the entry goes.
fn drop_worktree_registration(repo_path: &Path, worktree_path: &Path) -> Result<()> {
    let common = git_printed_path(
        repo_path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok_or_else(|| {
        anyhow!(
            "git could not name the repository of {}, so dux did not unregister the worktree at \
             {}",
            repo_path.display(),
            worktree_path.display()
        )
    })?;
    let naming: Vec<(PathBuf, PathBuf)> = std::fs::read_dir(common.join("worktrees"))
        .with_context(|| {
            format!(
                "dux could not read git's list of worktrees, so it did not unregister the \
                 worktree at {}",
                worktree_path.display()
            )
        })?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter_map(|entry| {
            let folder = registered_folder(&entry)?;
            same_place(&folder, worktree_path).then_some((entry, folder))
        })
        .collect();
    if naming.is_empty() {
        return Err(anyhow!(
            "git has no worktree registered at {}, so there is nothing to unregister",
            worktree_path.display()
        ));
    }
    let free: Vec<&PathBuf> = naming
        .iter()
        .filter(|(entry, folder)| {
            !entry.join("locked").exists()
                && matches!(
                    std::fs::symlink_metadata(folder),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound
                )
        })
        .map(|(entry, _)| entry)
        .collect();
    let admin = match free.as_slice() {
        [admin] => *admin,
        [] => {
            return Err(anyhow!(
                "git holds the worktree at {} locked, or its folder is there, so dux did not \
                 unregister it; unlock it with git worktree unlock if its folder is gone",
                worktree_path.display()
            ));
        }
        [_, _, ..] => {
            return Err(anyhow!(
                "git has more than one worktree registered at {} that it does not hold locked, \
                 so dux did not unregister any",
                worktree_path.display()
            ));
        }
    };
    #[cfg(test)]
    unregister_hooks::before_removal(worktree_path);
    nothing_at(worktree_path)?;
    std::fs::remove_dir_all(admin).with_context(|| {
        format!(
            "dux could not delete git's record of the worktree at {}",
            worktree_path.display()
        )
    })
}

/// Test builds only: what a test runs once an unregister has chosen git's entry to delete,
/// before it looks at the path a last time.
#[cfg(test)]
pub(crate) mod unregister_hooks {
    use std::path::{Path, PathBuf};

    /// What runs once before an unregister removes the entry of a worktree, by its path.
    type BeforeRemoval = (PathBuf, Box<dyn FnOnce() + Send>);

    /// The hooks set, each for one worktree.
    static BEFORE_REMOVAL: std::sync::Mutex<Vec<BeforeRemoval>> = std::sync::Mutex::new(Vec::new());

    /// Sets `run` to run, once, before an unregister removes the entry of the worktree at
    /// `worktree`.
    pub(crate) fn before_removal_at(worktree: &Path, run: Box<dyn FnOnce() + Send>) {
        BEFORE_REMOVAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((worktree.to_path_buf(), run));
    }

    /// Runs, once, what a test set to run before the entry of the worktree at `worktree` goes.
    pub(super) fn before_removal(worktree: &Path) {
        let run = {
            let mut set = BEFORE_REMOVAL
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            set.iter()
                .position(|(path, _)| path == worktree)
                .map(|at| set.remove(at).1)
        };
        if let Some(run) = run {
            run();
        }
    }
}

/// The folder git's worktree entry `admin` names, read from its `gitdir` file, which holds
/// the path of the worktree's `.git` file, relative to `admin` when git wrote it so.
fn registered_folder(admin: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::fs::read(admin.join("gitdir")).ok()?;
    let raw = raw.strip_suffix(b"\n").unwrap_or(&raw);
    let dot_git = admin.join(std::ffi::OsStr::from_bytes(raw));
    let mut folder = PathBuf::new();
    for part in dot_git.parent()?.components() {
        match part {
            std::path::Component::ParentDir => {
                folder.pop();
            }
            std::path::Component::CurDir => {}
            other => folder.push(other),
        }
    }
    Some(folder)
}

/// Whether `a` and `b` name one place: as written, or with the folders above each resolved.
fn same_place(a: &Path, b: &Path) -> bool {
    let resolved = |path: &Path| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?));
    a == b || resolved(a).is_some_and(|a| resolved(b).is_some_and(|b| a == b))
}

/// How long a worktree removal that failed while git still had the worktree
/// registered waits before its one retry (which looks at the folder again
/// first). Long enough for a process that was writing into the folder to have
/// been stopped, short enough to sit inside the removal's spinner. Not a user
/// setting: the removal is already bounded by the close grace, and this is
/// one pause on a failure path.
pub(crate) const WORKTREE_REMOVAL_RETRY_PAUSE: std::time::Duration =
    std::time::Duration::from_secs(1);

/// `git worktree remove --force` failed while git still lists the worktree and
/// its folder is still there: a transient refusal a second attempt may get past.
#[derive(Debug)]
pub struct RemovalWorthRetrying {
    /// The failed removal, with everything git printed.
    failed: crate::command_output::CommandFailed,
}

impl RemovalWorthRetrying {
    /// The removal of `worktree_path` failed, and git printed `said`.
    pub(crate) fn new(worktree_path: &Path, said: &str) -> Self {
        Self {
            failed: crate::command_output::CommandFailed::new(
                "git worktree remove failed",
                worktree_path,
                said,
            ),
        }
    }
}

impl std::fmt::Display for RemovalWorthRetrying {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.failed.fmt(f)
    }
}

impl std::error::Error for RemovalWorthRetrying {}

fn run_worktree_remove(repo_path: &Path, worktree_path: &Path) -> Result<std::process::Output> {
    Ok(git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "worktree",
            "remove",
            "--force",
            // `--` so a dash-leading path is a positional, never an option.
            "--",
            worktree_path.to_string_lossy().as_ref(),
        ])
        .output()?)
}

/// What a failed `git worktree remove --force` leaves, said. Usually "Directory
/// not empty": git deletes the files, finds the folder refilled, fails its last
/// `rmdir`, and has ALREADY dropped the registration, so the same command again
/// can only answer "is not a working tree". The folder is reported with a
/// [`LeftoverWorktreeFolder`] and deleted only once the user confirms.
fn finish_failed_removal(
    repo_path: &Path,
    worktree_path: &Path,
    output: &std::process::Output,
) -> Result<()> {
    if !worktree_path.exists() {
        // The worktree is gone from disk: forget THIS registration only, because a
        // bare `git worktree prune` is repository-wide and severs a sibling.
        if let Err(err) = forget_missing_worktree_registration(repo_path, worktree_path) {
            crate::logger::warn(&crate::format_whole!(
                "removed worktree {} is gone from disk, but its registration could not be \
                 forgotten: {err:#}",
                worktree_path.display()
            ));
        }
        return Ok(());
    }
    if worktree_is_registered(repo_path, worktree_path) {
        return Err(git_failed(
            "git worktree remove failed",
            worktree_path,
            &output.stderr,
        ));
    }
    let git_error = stderr_said(&output.stderr);
    let (leftovers, more) = list_leftovers(worktree_path, LEFTOVERS_NAMED);
    Err(anyhow::Error::new(LeftoverWorktreeFolder {
        path: worktree_path.to_path_buf(),
        leftovers,
        more,
        git_error,
        kept_branches: Vec::new(),
        gone_branches: Vec::new(),
        unchecked_branches: Vec::new(),
        in_manager: false,
    }))
}

/// How many leftover paths a [`LeftoverWorktreeFolder`] names.
pub(crate) const LEFTOVERS_NAMED: usize = 5;

/// Whether git lists `worktree_path` among the repository's worktrees, as a
/// question that can fail: the caller is about to delete the folder on the answer.
///
/// # Errors
///
/// Fails when git cannot list the repository's worktrees.
pub(crate) fn worktree_registration_checked(
    repo_path: &Path,
    worktree_path: &Path,
) -> Result<bool> {
    Ok(list_worktrees(repo_path)?
        .iter()
        .any(|entry| same_worktree_path(&entry.path, worktree_path)))
}

/// The worktree git lists at `worktree_path` among the repository's, `None` when it
/// lists none there.
///
/// # Errors
///
/// Fails when git cannot list the repository's worktrees.
pub(crate) fn listed_worktree_at(
    repo_path: &Path,
    worktree_path: &Path,
) -> Result<Option<GitWorktree>> {
    Ok(list_worktrees(repo_path)?
        .into_iter()
        .find(|entry| same_worktree_path(&entry.path, worktree_path)))
}

/// Whether git still lists `worktree_path` among the repository's worktrees; a git
/// that cannot answer reads as "not registered", which only skips the retry.
pub(crate) fn worktree_is_registered(repo_path: &Path, worktree_path: &Path) -> bool {
    let Ok(output) = git_program()
        .args([
            "-C",
            repo_path.to_string_lossy().as_ref(),
            "worktree",
            "list",
            "--porcelain",
            "-z",
        ])
        .output()
    else {
        return false;
    };
    output.status.success()
        && parse_worktree_registrations(&output.stdout)
            .iter()
            .any(|entry| same_worktree_path(&entry.path, worktree_path))
}

/// Up to `limit` of what is left in a folder git could not finish deleting, as
/// relative paths innermost first, plus how many more there are.
pub(crate) fn list_leftovers(folder: &Path, limit: usize) -> (Vec<String>, usize) {
    let mut leaves: Vec<String> = walkdir::WalkDir::new(folder)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .filter(|entry| {
            !entry.file_type().is_dir()
                || std::fs::read_dir(entry.path()).is_ok_and(|mut dir| dir.next().is_none())
        })
        .filter_map(|entry| {
            entry
                .path()
                .strip_prefix(folder)
                .ok()
                .map(|relative| relative.to_string_lossy().into_owned())
        })
        .collect();
    leaves.sort();
    let more = leaves.len().saturating_sub(limit);
    leaves.truncate(limit);
    (leaves, more)
}

/// A worktree removal git could only half finish: the registration is gone but
/// the folder is not. The branches the removal was asked to delete are KEPT,
/// because the folder still holds their files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverWorktreeFolder {
    /// The worktree folder that was left behind.
    pub path: std::path::PathBuf,
    /// Up to a handful of what is left, relative to `path`.
    pub leftovers: Vec<String>,
    /// How many more leftovers there are beyond `leftovers`.
    pub more: usize,
    /// git's own last word on it.
    pub git_error: String,
    /// The branches the removal was asked to delete, kept because the folder
    /// is still on disk, each at the commit it pointed at then.
    pub kept_branches: Vec<KeptBranch>,
    /// Branches the removal was asked to delete that did not exist any more.
    pub gone_branches: Vec<String>,
    /// Branches git could not be asked about, with why. Each is also in
    /// `kept_branches`, with no commit, so no later delete removes it.
    pub unchecked_branches: Vec<(String, String)>,
    /// Whether the worktree manager lists the folder (its record was written),
    /// which is when the message may send the user there.
    pub in_manager: bool,
}

/// A branch kept because the folder that holds its files was left behind, and
/// the commit it pointed at then: a later delete removes it only while it
/// still points there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptBranch {
    /// The branch's name.
    pub name: String,
    /// The object id `refs/heads/<name>` pointed at, `None` when git could
    /// not be asked; such a branch is never deleted by dux.
    pub oid: Option<String>,
    /// Where the branch came from, as the agent that held it recorded it;
    /// `None` when the worktree manager's own removal kept it.
    pub provenance: Option<crate::model::BranchProvenance>,
}

impl LeftoverWorktreeFolder {
    /// The sentence for a worktree git unregistered whose folder stayed on disk,
    /// with the folder, leftovers, branches and commands as chips.
    pub fn prose(&self) -> crate::prose::Prose {
        let mut prose = crate::prose::Prose::new()
            .text("Something kept writing into ")
            .name(crate::home_path::shorten_home(&self.path));
        push_leftover_file_names(&mut prose, &self.leftovers, self.more);
        if self.in_manager {
            prose.push_text(
                ", so the folder is still there. Stop it, then delete the folder from the \
                 project's worktree manager.",
            );
        } else {
            prose.push_text(
                ", so the folder is still there. Stop it, then delete the folder yourself.",
            );
        }
        let kept: Vec<&str> = self
            .kept_branches
            .iter()
            .filter(|b| b.oid.is_some())
            .map(|b| b.name.as_str())
            .collect();
        if !kept.is_empty() {
            let (noun, verb, pronoun) = if kept.len() == 1 {
                ("Branch", "was", "it")
            } else {
                ("Branches", "were", "them")
            };
            prose.push_text(format!(" {noun} "));
            prose.push_names(&kept);
            prose.push_text(format!(
                " {verb} kept because the folder is still on disk; "
            ));
            if self.in_manager {
                prose.push_text(format!(
                    "the worktree manager can delete {pronoun} with the folder."
                ));
            } else {
                prose.push_text(format!("delete {pronoun} with "));
                prose.push_name("git branch -D");
                prose.push_text(" once the folder is gone.");
            }
        }
        for name in &self.gone_branches {
            prose.push_text(" Branch ");
            prose.push_name(name);
            prose.push_text(" was already gone.");
        }
        for (name, _) in &self.unchecked_branches {
            prose.push_text(" Git could not check branch ");
            prose.push_name(name);
            prose.push_text(", so it was kept; delete it with ");
            prose.push_name(branch_delete_command(name));
            prose.push_text(" once the folder is gone.");
        }
        prose
    }
}

impl std::fmt::Display for LeftoverWorktreeFolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.prose().plain())
    }
}

impl std::error::Error for LeftoverWorktreeFolder {}

/// Appends what is left in a kept folder, ` (a, b and 3 more)`, when anything is.
pub(crate) fn push_leftover_file_names(
    prose: &mut crate::prose::Prose,
    leftovers: &[String],
    more: usize,
) {
    if leftovers.is_empty() {
        return;
    }
    prose.push_text(" (");
    if more > 0 {
        for (index, name) in leftovers.iter().enumerate() {
            if index > 0 {
                prose.push_text(", ");
            }
            prose.push_name(name);
        }
        prose.push_text(format!(" and {more} more"));
    } else {
        let names: Vec<&str> = leftovers.iter().map(String::as_str).collect();
        prose.push_names(&names);
    }
    prose.push_text(")");
}

/// Whether the worktree has anything uncommitted: staged, unstaged or untracked.
/// Untracked files count because `git worktree remove --force` deletes them and
/// they exist in no commit; only the presence of records is read.
pub(crate) fn worktree_is_dirty(worktree_path: &Path) -> Result<bool> {
    worktree_is_dirty_within(worktree_path, UNCOMMITTED_COUNT_TIMEOUT)
}

fn worktree_is_dirty_within(worktree_path: &Path, timeout: std::time::Duration) -> Result<bool> {
    // A scan that only reads: it never takes the index lock.
    let mut command = git_program();
    command.args([
        "--no-optional-locks",
        "-C",
        worktree_path.to_string_lossy().as_ref(),
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        // A submodule `.gitmodules` or the config ignores is still dirty.
        "--ignore-submodules=none",
    ]);
    let output = match crate::bounded_command::run_command_with_timeout(
        command,
        crate::bounded_command::ChildGroup::New,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        "git",
    ) {
        crate::bounded_command::CommandOutcome::Completed(output) => output,
        crate::bounded_command::CommandOutcome::TimedOut => {
            return Err(anyhow!(
                "git status for {} timed out and was stopped",
                worktree_path.display()
            ));
        }
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => {
            return Err(anyhow!(
                "git status could not be run for {}: {err}",
                worktree_path.display()
            ));
        }
    };
    if !output.status.success() {
        return Err(git_failed(
            format!("git status failed for {}", worktree_path.display()),
            worktree_path,
            &output.stderr,
        ));
    }
    Ok(!output.stdout.is_empty())
}

/// How many files in the worktree are not committed: modified, staged, deleted,
/// renamed or untracked, one per file, which is what `git worktree remove
/// --force` destroys; ignored files do not count, and a missing directory is 0.
///
/// Callers run it off the UI thread, and every flag the user's config could
/// change is passed explicitly.
///
/// # Errors
///
/// Fails when git cannot be run, `git status` fails, or it does not answer
/// within [`UNCOMMITTED_COUNT_TIMEOUT`].
pub fn uncommitted_file_count(worktree_path: &Path) -> Result<u32> {
    uncommitted_file_count_within(worktree_path, UNCOMMITTED_COUNT_TIMEOUT)
}

/// Whether copying `source`'s uncommitted changes into a worktree would carry anything:
/// a changed or new file or link, or a deletion. A change the copy skips, such as one
/// inside a submodule, does not count.
///
/// # Errors
///
/// Fails when the changes cannot be read, or `git status` does not answer within
/// [`UNCOMMITTED_COUNT_TIMEOUT`].
pub fn uncommitted_changes_to_copy(source: &Path) -> Result<bool> {
    Ok(uncommitted_files_to_copy(source)? > 0)
}

/// How many files copying `source`'s uncommitted changes into a worktree would carry: each
/// changed or new file or link and each deletion, one per file. A change the copy skips, a
/// submodule's content or a special file, is not counted, so this is the number the copy
/// really carries, which [`uncommitted_file_count`] is not.
///
/// # Errors
///
/// Fails when the changes cannot be read, or `git status` does not answer within
/// [`UNCOMMITTED_COUNT_TIMEOUT`].
pub fn uncommitted_files_to_copy(source: &Path) -> Result<u32> {
    uncommitted_files_to_copy_within(source, UNCOMMITTED_COUNT_TIMEOUT)
}

fn uncommitted_files_to_copy_within(source: &Path, timeout: std::time::Duration) -> Result<u32> {
    if !source.is_dir() {
        return Ok(0);
    }
    let plan = classify_uncommitted_records(&uncommitted_status_within(source, timeout)?)?;
    let carried = plan
        .copies
        .iter()
        .filter(
            |relative| match fs::symlink_metadata(source.join(relative)) {
                Ok(metadata) => copy_carries(metadata.file_type()),
                // Gone from the source: the copy removes it from the new worktree.
                Err(_) => true,
            },
        )
        .count();
    Ok(u32::try_from(plan.deletions.len() + carried).unwrap_or(u32::MAX))
}

/// Whether the copy carries a path of this type: a file or a link; anything else, a
/// submodule's folder or a special file, is skipped.
fn copy_carries(file_type: fs::FileType) -> bool {
    file_type.is_file() || file_type.is_symlink()
}

/// How long one worktree's uncommitted-file count or dirtiness check waits for
/// `git status`: a wedged filesystem must cost a failed answer, said as "dux
/// could not look", rather than holding the dialog. Longer than the ref probes
/// because a status walks the whole tree.
pub(crate) const UNCOMMITTED_COUNT_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(15);

fn uncommitted_file_count_within(
    worktree_path: &Path,
    timeout: std::time::Duration,
) -> Result<u32> {
    if !worktree_path.is_dir() {
        return Ok(0);
    }
    // A scan that only reads: it never takes the index lock.
    let mut command = git_program();
    command.args([
        "--no-optional-locks",
        "-C",
        worktree_path.to_string_lossy().as_ref(),
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--renames",
        "--ignore-submodules=none",
    ]);
    let output = match crate::bounded_command::run_command_with_timeout(
        command,
        crate::bounded_command::ChildGroup::New,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        "git",
    ) {
        crate::bounded_command::CommandOutcome::Completed(output) => output,
        crate::bounded_command::CommandOutcome::TimedOut => return Err(anyhow!("git timed out")),
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => {
            return Err(anyhow!("git could not be run: {err}"));
        }
    };
    if !output.status.success() {
        return Err(if stderr_said(&output.stderr).is_empty() {
            anyhow!("git status failed ({})", output.status)
        } else {
            git_failed("git status failed", worktree_path, &output.stderr)
        });
    }
    Ok(count_status_records(&output.stdout))
}

/// The number of files in `git status --porcelain=v1 -z` output, one per record,
/// where a rename or copy record's second path is part of the same file.
fn count_status_records(stdout: &[u8]) -> u32 {
    let mut records = stdout.split(|byte| *byte == 0).filter(|r| !r.is_empty());
    let mut count: u32 = 0;
    while let Some(record) = records.next() {
        count = count.saturating_add(1);
        let renamed = record
            .get(..2)
            .is_some_and(|xy| xy.iter().any(|column| matches!(column, b'R' | b'C')));
        if renamed {
            records.next();
        }
    }
    count
}

/// Remove a worktree and delete the branches the agent owned: `branch_name` is
/// the branch it is on now, and `initial_branch` the one it was born on, deleted
/// too when distinct because a birth branch left behind breaks recreating the
/// agent. Both deletions are BEST EFFORT, reported in the [`RemoveResult`].
///
/// # Errors
///
/// Fails when the worktree removal fails, or git cannot be run to delete a branch.
pub fn remove_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
    initial_branch: Option<&str>,
) -> Result<RemoveResult> {
    // The worktree half is shared with `remove_worktree_keep_branch`; only the
    // branch deletions below are this function's own.
    if let Err(err) = remove_worktree_keep_branch(repo_path, worktree_path) {
        // git let go of the worktree but the folder is left, still holding the
        // branches' files: they are kept, each recorded at the commit it is on now.
        return Err(match err.downcast::<LeftoverWorktreeFolder>() {
            Ok(mut leftover) => {
                for name in [Some(branch_name), initial_branch]
                    .into_iter()
                    .flatten()
                    .filter(|name| !name.is_empty())
                {
                    let seen = leftover.kept_branches.iter().any(|kept| kept.name == name)
                        || leftover.gone_branches.iter().any(|gone| gone == name);
                    if seen {
                        continue;
                    }
                    match resolve_branch_oid(repo_path, name) {
                        Ok(Some(oid)) => leftover.kept_branches.push(KeptBranch {
                            name: name.to_string(),
                            oid: Some(oid),
                            provenance: None,
                        }),
                        Ok(None) => leftover.gone_branches.push(name.to_string()),
                        // Not "gone": kept, with no commit to delete it by.
                        Err(err) => {
                            leftover.kept_branches.push(KeptBranch {
                                name: name.to_string(),
                                oid: None,
                                provenance: None,
                            });
                            leftover
                                .unchecked_branches
                                .push((name.to_string(), format!("{err:#}")));
                        }
                    }
                }
                anyhow::Error::new(leftover)
            }
            Err(err) => err,
        });
    }
    let branch = delete_branch_force(repo_path, branch_name)?;
    // Only a DISTINCT, non-empty birth branch is a second thing to delete. An
    // empty one comes from a session record that never had it recorded.
    let initial = match initial_branch {
        Some(initial) if !initial.is_empty() && initial != branch_name => {
            Some(delete_branch_force(repo_path, initial)?)
        }
        _ => None,
    };
    Ok(RemoveResult {
        branch,
        initial_branch: initial,
    })
}

/// The file listing returned by [`worktree_files`].
#[derive(Debug, Clone)]
pub struct WorktreeFileList {
    /// The worktree's files, relative to its root.
    pub files: Vec<String>,
    /// `true` when the walk hit the caller's `max_files` cap and some entries
    /// were omitted. The client may surface a subtle hint.
    pub truncated: bool,
}

/// Walk the worktree's filesystem and return every file path relative to it,
/// excluding `.git/objects/` and `.git/logs/` for performance but keeping the
/// rest of `.git/` so the editor can open `config`, `HEAD` and hooks read-only;
/// symlinked directories are not followed and appear as leaf entries.
///
/// This feeds the editor's file-search index, not its tree. Returns at most
/// `max_files` entries, setting `truncated` if more exist; 0 disables the cap.
///
/// # Errors
///
/// Never fails today: entries the walk cannot read are skipped.
pub fn worktree_files(worktree_path: &Path, max_files: usize) -> Result<WorktreeFileList> {
    Ok(walk_files(worktree_path, max_files, DotDirectories::Walked))
}

/// The same flat walk for a root that is NOT a worktree: the directory a
/// terminal was spawned in, backing a terminal-rooted editor's search box.
///
/// It prunes dot DIRECTORIES, unlike [`worktree_files`], because a terminal
/// routinely roots in a home directory where they are caches and state that can
/// dwarf the walk; plain dotFILES are kept, because a `.bashrc` is what someone
/// opens. The prune is not containment: what bounds the walk is the same
/// `search_index_max_files` cap and the trusted-access model.
///
/// # Errors
///
/// Never fails today: entries the walk cannot read are skipped.
pub fn rooted_files(root: &Path, max_files: usize) -> Result<WorktreeFileList> {
    Ok(walk_files(root, max_files, DotDirectories::Pruned))
}

/// Whether a flat walk descends into directories whose name starts with a dot;
/// named rather than a bare bool so the call sites read as the decision they are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DotDirectories {
    Walked,
    Pruned,
}

fn walk_files(
    worktree_path: &Path,
    max_files: usize,
    dot_dirs: DotDirectories,
) -> WorktreeFileList {
    use walkdir::WalkDir;

    let wt = worktree_path.to_path_buf();
    let mut files: Vec<String> = Vec::new();
    let mut truncated = false;

    let walker = WalkDir::new(worktree_path)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(move |e| {
            // Prune .git/objects and .git/logs subtrees entirely.
            if e.file_type().is_dir() {
                if dot_dirs == DotDirectories::Pruned
                    && e.file_name().to_string_lossy().starts_with('.')
                {
                    return false;
                }
                let pruned = e.path().strip_prefix(&wt).is_ok_and(|rel| {
                    let r = rel.to_string_lossy();
                    r == ".git/objects"
                        || r.starts_with(".git/objects/")
                        || r == ".git/logs"
                        || r.starts_with(".git/logs/")
                });
                if pruned {
                    return false;
                }
            }
            true
        });

    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                // Permission error, broken symlink, etc.: skip and continue, so
                // one broken entry cannot blank the entire listing.
                logger::warn(&format!("worktree_files: skipping entry: {e}"));
                continue;
            }
        };
        // Only leaf paths: directories are structural. A symlinked dir appears as
        // a Symlink (follow_links=false), so it is emitted and not recursed.
        if entry.file_type().is_dir() {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(worktree_path) {
            if max_files > 0 && files.len() >= max_files {
                truncated = true;
                break;
            }
            files.push(rel.to_string_lossy().into_owned());
        }
    }

    files.sort();
    WorktreeFileList { files, truncated }
}

/// One entry in a single-directory listing for the web editor's lazy file tree,
/// produced by [`list_dir`]; it never recurses and never caps.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DirEntryInfo {
    /// The child's own name (final path segment), never a full path.
    pub name: String,
    /// The child's worktree-relative path (`parent_rel/name`, or `name` at root).
    pub path: String,
    /// True when the entry is a directory (a real dir, or a symlink resolving to
    /// one still inside the worktree; those are expandable).
    pub is_dir: bool,
    /// True when the entry is a symlink of any kind; a symlinked dir escaping the
    /// worktree is reported with `is_dir = false` and `expandable = false`.
    pub is_symlink: bool,
    /// True when the UI may request this entry's children via [`list_dir`]; false
    /// for a file or a symlinked dir whose target is outside the worktree.
    pub expandable: bool,
}

/// List exactly one directory of the worktree for the web editor's lazy file tree:
/// a single `read_dir`, no recursion, no cap. `rel_dir` is worktree relative, and
/// `""` lists the root; traversal, absolute paths and symlinks escaping the
/// worktree are refused, while `.git/` is listable.
///
/// # Errors
///
/// Fails when `rel_dir` escapes the worktree or the directory cannot be read.
pub fn list_dir(worktree: &Path, rel_dir: &str) -> Result<Vec<DirEntryInfo>> {
    let abs_dir = if rel_dir.is_empty() {
        worktree.to_path_buf()
    } else {
        let (abs, _is_git_dir, is_outside) =
            crate::worktree_file::resolve_worktree_path_for_read(worktree, rel_dir)?;
        if is_outside {
            return Err(anyhow::Error::new(
                crate::worktree_file::WorktreePathError::EscapesWorktree {
                    path: rel_dir.to_string(),
                },
            ));
        }
        abs
    };

    let mut entries: Vec<DirEntryInfo> = Vec::new();
    for entry in std::fs::read_dir(&abs_dir)? {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                logger::warn(&format!("list_dir: skipping entry: {e}"));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                logger::warn(&format!("list_dir: skipping entry {name}: {e}"));
                continue;
            }
        };
        let is_symlink = ft.is_symlink();
        let (is_dir, expandable) = if is_symlink {
            // Follow the link to learn whether the target is a directory; a
            // dangling symlink is a plain non-expandable leaf.
            let target_is_dir = std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir());
            if target_is_dir {
                // Expandable only when the resolved target stays inside the
                // worktree; an escaping symlinked dir is shown but never walked.
                let in_tree = crate::worktree_file::resolve_worktree_path_for_read(worktree, &path)
                    .is_ok_and(|(_, _, is_outside)| !is_outside);
                (in_tree, in_tree)
            } else {
                (false, false)
            }
        } else {
            let d = ft.is_dir();
            (d, d)
        };
        entries.push(DirEntryInfo {
            name,
            path,
            is_dir,
            is_symlink,
            expandable,
        });
    }

    drop_lossy_duplicates(&mut entries);

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(entries)
}

/// Drop later entries whose lossy path repeats an earlier one: two non-UTF-8
/// names can collide there, and the client keys tree rows by path.
fn drop_lossy_duplicates(entries: &mut Vec<DirEntryInfo>) {
    let mut seen_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    entries.retain(|e| {
        if seen_paths.insert(e.path.clone()) {
            true
        } else {
            logger::warn(&format!(
                "list_dir: dropping duplicate entry after lossy UTF-8 name conversion: {}",
                e.path
            ));
            false
        }
    });
}

/// The source path a row carries, which is only ever a rename's or a copy's:
/// the other side of the same record may be an ordinary modification.
fn rename_source(status: char, source: Option<&String>) -> Option<String> {
    if matches!(status, 'R' | 'C') {
        source.cloned()
    } else {
        None
    }
}

/// The changed files as the Changes views show them: a submodule the repository's
/// `.gitmodules` or config says to ignore is left out, as `git status` does; for
/// rendering only, so decisions ask [`changed_files_for_decisions`].
///
/// # Errors
///
/// Fails when git cannot be run or its status or numstat cannot be read.
pub fn changed_files_for_display(
    worktree_path: &Path,
) -> Result<(Vec<ChangedFile>, Vec<ChangedFile>)> {
    changed_files_with(worktree_path, Submodules::AsConfigured)
}

/// The changed files for a decision: every submodule change, whatever
/// `.gitmodules` or the config says, so the decision agrees with what git acts on.
///
/// # Errors
///
/// Fails when git cannot be run or its status or numstat cannot be read.
pub fn changed_files_for_decisions(
    worktree_path: &Path,
) -> Result<(Vec<ChangedFile>, Vec<ChangedFile>)> {
    changed_files_with(worktree_path, Submodules::All)
}

/// Which submodule changes a listing includes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Submodules {
    /// What the repository's own `ignore` settings leave in.
    AsConfigured,
    /// Every one (`--ignore-submodules=none`).
    All,
}

/// Sort `git status --porcelain=v1 -z` output into staged rows, unstaged rows
/// (untracked included, a whole folder as one row), and untracked folders.
fn sort_status_entries(stdout: &[u8]) -> (Vec<ChangedFile>, Vec<ChangedFile>, Vec<String>) {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked_folders = Vec::new();

    for entry in parse_status_porcelain_z(stdout) {
        let index_status = entry.index_status;
        let worktree_status = entry.worktree_status;
        let path = entry.path;
        let source = entry.renamed_from;

        if index_status == '?' && worktree_status == '?' {
            // A trailing slash is how git says "this whole folder": the row
            // keeps the bare path and says so in its kind, counted below.
            let (path, kind) = match path.strip_suffix('/') {
                Some(folder) => {
                    untracked_folders.push(folder.to_string());
                    (
                        folder.to_string(),
                        crate::model::ChangedFileKind::directory(0),
                    )
                }
                None => (path, crate::model::ChangedFileKind::File),
            };
            unstaged.push(ChangedFile {
                status: "?".to_string(),
                path,
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind,
                non_utf8_name: false,
            });
            continue;
        }

        if index_status != ' ' {
            staged.push(ChangedFile {
                status: index_status.to_string(),
                path: path.clone(),
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: rename_source(index_status, source.as_ref()),
                kind: crate::model::ChangedFileKind::File,
                non_utf8_name: false,
            });
        }

        if worktree_status != ' ' {
            unstaged.push(ChangedFile {
                status: worktree_status.to_string(),
                path: path.clone(),
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: rename_source(worktree_status, source.as_ref()),
                kind: crate::model::ChangedFileKind::File,
                non_utf8_name: false,
            });
        }
    }
    (staged, unstaged, untracked_folders)
}

/// The staged numstat, and each folder staged whole given its files' line sums,
/// read within the same budget the unstaged side reads under.
fn staged_stats_with_folder_sums(
    worktree: &str,
    staged: &mut [ChangedFile],
) -> HashMap<String, DiffStat> {
    let mut staged_budget = UNTRACKED_STATS_MAX_FILES;
    let mut summed_folders: HashSet<String> = HashSet::new();
    let mut skipped_folders: Vec<String> = Vec::new();
    for file in staged.iter().filter(|file| file.is_folder()) {
        let files = file.file_count();
        if file.is_expandable() && files <= staged_budget {
            staged_budget -= files;
            summed_folders.insert(file.path.clone());
        } else {
            skipped_folders.push(file.path.clone());
        }
    }
    let staged_stats = staged_numstat(worktree, &skipped_folders);
    if !summed_folders.is_empty() {
        let mut sums: HashMap<&str, (usize, usize)> = HashMap::new();
        for (path, stat) in &staged_stats {
            let DiffStat::Text(additions, deletions) = stat else {
                continue;
            };
            if let Some(owner) = path
                .match_indices('/')
                .map(|(index, _)| &path[..index])
                .find(|ancestor| summed_folders.contains(*ancestor))
            {
                let sum = sums.entry(owner).or_default();
                sum.0 += additions;
                sum.1 += deletions;
            }
        }
        let sums: HashMap<String, (usize, usize)> =
            sums.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        for file in staged
            .iter_mut()
            .filter(|file| summed_folders.contains(&file.path))
        {
            if let Some((additions, deletions)) = sums.get(&file.path) {
                file.additions = *additions;
                file.deletions = *deletions;
            }
        }
    }
    staged_stats
}

/// One listing, failed whole when any git child it ran was stopped at its
/// deadline (see [`listing_child`]), with what a lock left behind means.
fn changed_files_with(
    worktree_path: &Path,
    submodules: Submodules,
) -> Result<(Vec<ChangedFile>, Vec<ChangedFile>)> {
    // The display listing feeds the changes list; the decision listing is the
    // one a change runs before it acts (see `Submodules`).
    let read = || list_changed_files(worktree_path, submodules);
    let purpose = match submodules {
        Submodules::AsConfigured => listing_child::Purpose::Display,
        Submodules::All => listing_child::Purpose::Change,
    };
    let (listing, stopped) =
        listing_child::stopped_within(|| listing_child::with_purpose(purpose, read));
    let Some(stopped) = stopped else {
        return listing;
    };
    let lock = IndexLockWait::unwaited(worktree_path);
    Err(match lock.leftover_note() {
        Some(note) => anyhow!("{stopped} {note}"),
        None => anyhow!("{stopped}"),
    })
}

/// The listing's `git status --porcelain=v1 -z`, its standard output.
fn status_porcelain(worktree_path: &Path, submodules: Submodules) -> Result<Vec<u8>> {
    let mut command = git_program();
    // Only reads: git's index lock stays free for a commit somebody starts meanwhile.
    command.args([
        "--no-optional-locks",
        "-C",
        worktree_path.to_string_lossy().as_ref(),
        "status",
        "--porcelain=v1",
        "-z",
        // git's own default: an untracked folder with nothing tracked inside it is
        // ONE entry, `dir/`; `all` listed a 30,000-file `node_modules` as 30,000 rows.
        "--untracked-files=normal",
    ]);
    if submodules == Submodules::All {
        command.arg("--ignore-submodules=none");
    }
    let output = listing_child::output(&mut command, "git status")?;
    if !output.status.success() {
        return Err(git_failed(
            "git status failed",
            worktree_path,
            &output.stderr,
        ));
    }
    Ok(output.stdout)
}

fn list_changed_files(
    worktree_path: &Path,
    submodules: Submodules,
) -> Result<(Vec<ChangedFile>, Vec<ChangedFile>)> {
    let wt = worktree_path.to_string_lossy();
    let status = status_porcelain(worktree_path, submodules)?;
    let (staged, mut unstaged, untracked_folders) = sort_status_entries(&status);

    // What each folded folder holds, a count git could not produce failing the
    // read. Loose files are served first and folders share what is left, so a
    // file beside a large folder keeps its count within one read budget.
    let loose_untracked = unstaged
        .iter()
        .filter(|file| file.status == "?" && !file.is_folder())
        .count();
    let mut read_budget = UNTRACKED_STATS_MAX_FILES.saturating_sub(loose_untracked);
    if !untracked_folders.is_empty() {
        let counts =
            folding::count_untracked_folders(worktree_path, &untracked_folders, &mut read_budget)?;
        folding::apply_folder_counts(&mut unstaged, counts);
    }
    let mut staged = folding::fold_added_directories(worktree_path, staged, &unstaged);

    // Resolve the git call's answer to a map FIRST, so a failed `git diff` costs
    // tracked rows their line counts and not the untracked files' in-process counts.
    let tracked_stats = unstaged_numstat(wt.as_ref());
    // A folder staged whole carries its files' line sums, read only while they fit
    // what is left of the budget; the rest are skipped and carry no lines.
    let staged_stats = staged_stats_with_folder_sums(wt.as_ref(), &mut staged);

    // `-\t-` means a binary to numstat and an excluded path alike, so one batched
    // `check-attr` over the countless rows narrows it down, and each candidate's
    // own bytes settle it (see `paths_excluded_from_diffs`).
    let attribute_unset = paths_excluded_from_diffs(
        wt.as_ref(),
        &countless_paths(&[&tracked_stats, &staged_stats]),
    );
    let excluded_unstaged = diff_excluded_rows(
        worktree_path,
        &attribute_unset,
        &tracked_stats,
        ContentSide::Worktree,
    );
    let excluded_staged = diff_excluded_rows(
        worktree_path,
        &attribute_unset,
        &staged_stats,
        ContentSide::Index,
    );

    apply_unstaged_stats(
        worktree_path,
        &mut unstaged,
        &tracked_stats,
        &excluded_unstaged,
        UNTRACKED_STATS_MAX_FILES,
    );

    for file in &mut staged {
        if let Some(stat) = staged_stats.get(&file.path) {
            apply_stat(file, stat, &excluded_staged);
        }
    }

    Ok((staged, unstaged))
}

/// Per-path line counts for the tracked, unstaged changes in `worktree`, or an
/// empty map when the git call could not run or exited non-zero, because the
/// untracked counting is an independent source that still has something to say.
///
/// `git diff` takes the index lock whatever `--no-optional-locks` says, so this
/// asks the plumbing `git diff-files`, which takes none; the config settings
/// that change what `git diff` counts are passed to it as flags.
fn unstaged_numstat(worktree: &str) -> HashMap<String, DiffStat> {
    let mut command = git_program();
    command.args(["-C", worktree, "diff-files", "--numstat", "-z"]);
    command.args(porcelain_diff_flags(worktree));
    listing_child::output(&mut command, "git diff")
        .ok()
        .filter(|ns| ns.status.success())
        .map_or_default(|ns| parse_numstat(&ns.stdout))
}

/// The flags that make a plumbing diff in `worktree` count what `git diff` counts:
/// the configured `diff.algorithm` and `diff.ignoreSubmodules`, and rename
/// detection as `diff.renames` sets it.
fn porcelain_diff_flags(worktree: &str) -> Vec<String> {
    let mut command = git_program();
    command.args([
        "-C",
        worktree,
        "config",
        "-z",
        "--get-regexp",
        r"^diff\.(algorithm|renames|ignoresubmodules)$",
    ]);
    let configured = listing_child::output(&mut command, "git config")
        .ok()
        .filter(|out| out.status.success())
        .map_or_default(|out| out.stdout);
    let mut algorithm = None;
    let mut renames = "-M".to_string();
    let mut submodules = None;
    for record in configured.split(|byte| *byte == 0) {
        let record = String::from_utf8_lossy(record);
        let Some((key, value)) = record.split_once('\n') else {
            continue;
        };
        match (key, value.trim().to_ascii_lowercase().as_str()) {
            ("diff.algorithm", value) => algorithm = Some(format!("--diff-algorithm={value}")),
            ("diff.renames", "false" | "no" | "off" | "0") => renames = "--no-renames".into(),
            ("diff.renames", "copy" | "copies") => renames = "-C".into(),
            ("diff.renames", _) => renames = "-M".into(),
            ("diff.ignoresubmodules", value) => {
                submodules = Some(format!("--ignore-submodules={value}"));
            }
            _ => {}
        }
    }
    algorithm
        .into_iter()
        .chain(submodules)
        .chain(std::iter::once(renames))
        .collect()
}

/// Per-path line counts for the staged changes in `worktree`, or an empty map on
/// a failed call for the same reason [`unstaged_numstat`] does.
///
/// `skip` names folders staged whole whose blobs are left unread; each is a
/// literal-magic `exclude` pathspec after `--`, and past a few hundred folders
/// the exclusion is dropped and everything counted, which costs time only.
fn staged_numstat(worktree: &str, skip: &[String]) -> HashMap<String, DiffStat> {
    const MAX_SKIPPED_FOLDERS: usize = 256;
    let mut command = git_program();
    command.args(["-C", worktree, "diff", "--cached", "--numstat", "-z"]);
    if !skip.is_empty() && skip.len() <= MAX_SKIPPED_FOLDERS {
        command.args(["--", "."]);
        command.args(skip.iter().map(|dir| format!(":(exclude,literal){dir}")));
    }
    listing_child::output(&mut command, "git diff --cached")
        .ok()
        .filter(|ns| ns.status.success())
        .map_or_default(|ns| parse_numstat(&ns.stdout))
}

/// Every path git answered `-\t-` for, across the numstat maps of one sweep,
/// sorted and deduplicated so the follow-up question is asked once per path.
fn countless_paths(stats: &[&HashMap<String, DiffStat>]) -> Vec<String> {
    let mut paths: Vec<String> = stats
        .iter()
        .flat_map(|map| map.iter())
        .filter(|(_, stat)| matches!(stat, DiffStat::Binary))
        .map(|(path, _)| path.clone())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// Which of `paths` carry an UNSET `diff` attribute, necessary but not sufficient
/// for a path excluded from diffs: `-diff` and the `binary` macro both unset it, and
/// a `-diff` path may still hold NUL bytes, so this answers candidates and the caller
/// sniffs each one's content. Attributes come from the WORKTREE's `.gitattributes`.
fn paths_excluded_from_diffs(worktree: &str, paths: &[String]) -> HashSet<String> {
    if paths.is_empty() {
        return HashSet::new();
    }

    let mut payload = Vec::new();
    for path in paths {
        payload.extend_from_slice(path.as_bytes());
        payload.push(0);
    }

    // The input is fed from its own thread: check-attr answers three records per
    // path, so a large batch could fill the output pipe and deadlock the writer.
    let output = listing_child::output_with_input(
        git_program().args(["-C", worktree, "check-attr", "-z", "--stdin", "diff"]),
        payload,
        "git check-attr",
    );

    match output {
        Ok(out) if out.status.success() => parse_check_attr_z(&out.stdout),
        _ => HashSet::new(),
    }
}

/// Parse `git check-attr -z` output: NUL-delimited records in groups of three
/// (path, attribute, value), and collect the paths whose value is `unset`.
fn parse_check_attr_z(raw: &[u8]) -> HashSet<String> {
    let mut excluded = HashSet::new();
    let mut fields = raw.split(|byte| *byte == 0);
    while let (Some(path), Some(_attr), Some(value)) = (fields.next(), fields.next(), fields.next())
    {
        if path.is_empty() {
            continue;
        }
        if value == b"unset"
            && let Ok(path) = std::str::from_utf8(path)
        {
            excluded.insert(path.to_string());
        }
    }
    excluded
}

/// Which side's bytes answer "is this really text", for a countless row whose
/// `diff` attribute is unset: a staged change is the index's blob.
#[derive(Clone, Copy)]
enum ContentSide {
    Worktree,
    Index,
}

/// Of the countless rows in `stats` whose attribute is unset, the ones whose
/// content is really text, by git's own NUL-in-the-first-[`BINARY_SNIFF_BYTES`]
/// rule; anything that cannot be read stays binary.
fn diff_excluded_rows(
    worktree_path: &Path,
    attribute_unset: &HashSet<String>,
    stats: &HashMap<String, DiffStat>,
    side: ContentSide,
) -> HashSet<String> {
    stats
        .iter()
        .filter(|(path, stat)| {
            matches!(stat, DiffStat::Binary) && attribute_unset.contains(path.as_str())
        })
        .filter(|(path, _)| content_looks_like_text(worktree_path, path, side))
        .map(|(path, _)| path.clone())
        .collect()
}

/// Whether one path's content on `side` is text by git's NUL rule. False for
/// anything that could not be read at all.
fn content_looks_like_text(worktree_path: &Path, rel_path: &str, side: ContentSide) -> bool {
    let prefix = match side {
        // A deleted row has no file on disk, and a diffed change always has a blob
        // behind it, so the index is the fallback rather than a second guess.
        ContentSide::Worktree => file_prefix_on_disk(&worktree_path.join(rel_path))
            .or_else(|| index_blob_prefix(worktree_path, rel_path)),
        ContentSide::Index => index_blob_prefix(worktree_path, rel_path),
    };
    matches!(prefix, Some(bytes) if !bytes.contains(&0))
}

/// The first [`BINARY_SNIFF_BYTES`] bytes of a file on disk, or `None` when it
/// cannot be read.
fn file_prefix_on_disk(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;

    let file = fs::File::open(path).ok()?;
    let mut prefix = Vec::new();
    file.take(crate::numeric::usize_to_u64(BINARY_SNIFF_BYTES))
        .read_to_end(&mut prefix)
        .ok()?;
    Some(prefix)
}

/// The first [`BINARY_SNIFF_BYTES`] bytes of a path's index blob, or `None` when
/// there is none or git could not run; `cat-file -p :<path>` is plumbing, and the
/// leading colon keeps a dash-leading path from reading as an option.
fn index_blob_prefix(worktree_path: &Path, rel_path: &str) -> Option<Vec<u8>> {
    // Only the sniff is read: the pipe is dropped after it, so a blob larger than
    // the sniff gets EPIPE and exits; a listing child, held to the listing deadline.
    let output = listing_child::output_prefix(
        git_program().args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "cat-file",
            "-p",
            &format!(":{rel_path}"),
        ]),
        crate::numeric::usize_to_u64(BINARY_SNIFF_BYTES),
        "git cat-file",
    )
    .ok()?;
    // A blob that fit exits 0 and a larger one is killed by SIGPIPE, which is
    // success here; only an absent path answers None.
    if !output.status.success() && output.stdout.is_empty() {
        return None;
    }
    Some(output.stdout)
}

/// Put one numstat answer onto its row: a countless row is a binary or a path
/// excluded from diffs, and `excluded` is the only thing that tells them apart.
fn apply_stat(file: &mut ChangedFile, stat: &DiffStat, excluded: &HashSet<String>) {
    match stat {
        DiffStat::Text(additions, deletions) => {
            file.additions = *additions;
            file.deletions = *deletions;
        }
        DiffStat::Binary => {
            if excluded.contains(&file.path) {
                file.diff_excluded = true;
            } else {
                file.binary = true;
            }
        }
    }
}

/// Fill in the line counts of the unstaged rows: `tracked` for anything git
/// diffed, and an in-process read for untracked files git has no state for.
///
/// `tracked` is a plain map so the independence is type-evident; `excluded` tells
/// a countless tracked row from a binary one, and the untracked arm ignores it
/// because its count is an in-process read under git's own NUL rule.
fn apply_unstaged_stats(
    worktree_path: &Path,
    unstaged: &mut [ChangedFile],
    tracked: &HashMap<String, DiffStat>,
    excluded: &HashSet<String>,
    mut untracked_stats_budget: usize,
) {
    for file in unstaged.iter_mut() {
        if let Some(stat) = tracked.get(&file.path) {
            apply_stat(file, stat, excluded);
        } else if file.status == "?" && !file.is_folder() {
            if untracked_stats_budget == 0 {
                continue;
            }
            untracked_stats_budget -= 1;
            match untracked_file_stat(&worktree_path.join(&file.path)) {
                DiffStat::Text(a, d) => {
                    file.additions = a;
                    file.deletions = d;
                }
                DiffStat::Binary => {
                    file.binary = true;
                }
            }
        }
    }
}

/// Line counts for one UNTRACKED file, read in this process: asking git costs one
/// `git diff --no-index` subprocess per file, and a poller reads the panel. The rules
/// are git's own: a NUL within the first [`BINARY_SNIFF_BYTES`] is binary, otherwise
/// every line counts, and a `-diff` attribute is deliberately not consulted.
pub(crate) fn untracked_file_stat(path: &Path) -> DiffStat {
    // Only a regular file is opened. A symlink is counted as git counts one: its
    // content is the target path, one line, and the target is never read. A FIFO,
    // socket or device has no lines, and opening a FIFO would block the listing.
    let Ok(meta) = fs::symlink_metadata(path) else {
        return DiffStat::Text(0, 0);
    };
    if meta.file_type().is_symlink() {
        let lines =
            fs::read_link(path).map_or(0, |target| usize::from(!target.as_os_str().is_empty()));
        return DiffStat::Text(lines, 0);
    }
    if !meta.is_file() {
        return DiffStat::Text(0, 0);
    }
    let Ok(file) = fs::File::open(path) else {
        // Unreadable, or a dangling symlink, or gone between the status sweep
        // and now. Nothing to count and nothing to claim about it.
        return DiffStat::Text(0, 0);
    };
    count_file_lines(file, None).unwrap_or(DiffStat::Text(0, 0))
}

/// Line counts for one regular file up to `max_bytes`; returns `None` when the
/// file exceeds `max_bytes` (so callers skip `+N` without flagging it binary).
pub(crate) fn untracked_regular_file_stat_within(path: &Path, max_bytes: u64) -> Option<DiffStat> {
    use rustix::fs::{Mode, OFlags};

    if max_bytes == 0 {
        return None;
    }
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = fs::File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    count_file_lines(file, Some(max_bytes))
}

fn count_file_lines(file: fs::File, max_bytes: Option<u64>) -> Option<DiffStat> {
    let mut reader = std::io::BufReader::new(file);
    let mut buffer = [0_u8; 8192];
    let mut lines = 0_usize;
    let mut read_so_far = 0_u64;
    let mut last_byte = None;
    loop {
        let filled = match std::io::Read::read(&mut reader, &mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(ref err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Some(DiffStat::Text(0, 0)),
        };
        let next_total = read_so_far.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
        if let Some(limit) = max_bytes
            && next_total > limit
        {
            return None;
        }
        let chunk = &buffer[..filled];
        let sniff_limit = u64::try_from(BINARY_SNIFF_BYTES).unwrap_or(u64::MAX);
        if read_so_far < sniff_limit {
            let remaining = usize::try_from(sniff_limit - read_so_far).unwrap_or(filled);
            let sniff = &chunk[..filled.min(remaining)];
            if sniff.contains(&0) {
                return Some(DiffStat::Binary);
            }
        }
        #[expect(
            clippy::naive_bytecount,
            reason = "counting the newlines of one read buffer needs no extra dependency"
        )]
        let newlines = chunk.iter().filter(|byte| **byte == b'\n').count();
        lines += newlines;
        last_byte = chunk.last().copied();
        read_so_far = next_total;
    }
    // A final line with no newline after it is still a line git counts.
    if matches!(last_byte, Some(byte) if byte != b'\n') {
        lines += 1;
    }
    Some(DiffStat::Text(lines, 0))
}

/// The git oracle the in-process counting replaced, kept as the thing the
/// parity test measures against. Never called outside tests.
#[cfg(test)]
fn untracked_file_diff_stat(worktree_path: &Path, rel_path: &str) -> Option<DiffStat> {
    let output = git_program()
        .args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "diff",
            "--no-index",
            "--numstat",
            "-z",
            "--",
            NULL_DEVICE,
            rel_path,
        ])
        .output()
        .ok()?;

    if !output.status.success() && output.status.code() != Some(1) {
        return None;
    }

    parse_numstat(&output.stdout).into_values().next()
}

fn parse_numstat(raw: &[u8]) -> HashMap<String, DiffStat> {
    let mut stats = HashMap::new();
    let mut records = raw.split(|byte| *byte == 0).peekable();

    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        let Some((path, stat)) = parse_numstat_record(record, &mut records) else {
            continue;
        };
        stats.insert(path, stat);
    }

    stats
}

fn parse_numstat_line(line: &str) -> Option<DiffStat> {
    let mut parts = line.split('\t');
    let add = parts.next()?;
    let del = parts.next()?;
    if add == "-" || del == "-" {
        Some(DiffStat::Binary)
    } else {
        Some(DiffStat::Text(add.parse().ok()?, del.parse().ok()?))
    }
}

/// The porcelain status codes git reports for one worktree-relative path: both
/// halves `None` for a tracked file with nothing pending, `unstaged: "?"` for an
/// untracked one, and raw single-character codes the surfaces already render.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct FileStatusCodes {
    pub staged: Option<String>,
    pub unstaged: Option<String>,
}

/// Ask git for the status of exactly one path for the web editor's file-info
/// panel; `Ok(None)` means the directory is not a git repository at all.
///
/// The `--` separator keeps a dash-leading path from reading as an option, and
/// the `:(literal)` magic makes a name with a glob character match itself. A
/// failure is classified: no repository answers `None`, anything else is an error.
pub(crate) fn file_status(worktree: &Path, rel_path: &str) -> Result<Option<FileStatusCodes>> {
    let wt = worktree.to_string_lossy();
    // No index lock: one file's status, read outside the worktree's lane, must
    // not refuse a commit somebody starts meanwhile.
    let output = git_program()
        .args([
            "--no-optional-locks",
            "-C",
            wt.as_ref(),
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
        ])
        .arg(format!(":(literal){rel_path}"))
        .output()?;
    if !output.status.success() {
        if !is_inside_work_tree(worktree)? {
            return Ok(None);
        }
        return Err(git_failed(
            format!("git status failed for {rel_path}"),
            worktree,
            &output.stderr,
        ));
    }
    let entry = parse_status_porcelain_z(&output.stdout)
        .into_iter()
        .find(|e| e.path == rel_path);
    let Some(entry) = entry else {
        return Ok(Some(FileStatusCodes {
            staged: None,
            unstaged: None,
        }));
    };
    // An untracked entry is `??`; report it once, on the worktree side, the
    // same way `changed_files` files it under `unstaged`.
    if entry.index_status == '?' && entry.worktree_status == '?' {
        return Ok(Some(FileStatusCodes {
            staged: None,
            unstaged: Some("?".to_string()),
        }));
    }
    let code = |c: char| (c != ' ').then(|| c.to_string());
    Ok(Some(FileStatusCodes {
        staged: code(entry.index_status),
        unstaged: code(entry.worktree_status),
    }))
}

/// True when `path` sits inside a git working tree; used only to classify a
/// failed `git status` (no repository versus a real failure).
///
/// A spawn failure propagates rather than answering `false`, because "git is not
/// installed" and "not a repository" are different facts. That propagation is
/// untested by construction: `git_program()` has no seam, and a global `PATH`
/// change would affect every git test in the one test binary, so no seam is added.
fn is_inside_work_tree(path: &Path) -> Result<bool> {
    let output = git_program()
        .args([
            "-C",
            path.to_string_lossy().as_ref(),
            "rev-parse",
            "--is-inside-work-tree",
        ])
        .output()?;
    Ok(output.status.success())
}

/// Which repository owns `dir`, as its top-level working-tree path, `Ok(None)`
/// for no repository at all and a spawn failure as an error.
///
/// This tells a NESTED repository from the worktree it sits in: a nested clone or
/// submodule is opaque to the outer repository, whose status lists nothing under
/// it, which is indistinguishable from clean unless somebody asks. The spawn
/// failure is untested by construction, for the same reason as [`is_inside_work_tree`].
pub(crate) fn repository_root(dir: &Path) -> Result<Option<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let output = git_program()
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !output.status.success() {
        return Ok(None);
    }
    // The path's own bytes, up to the one newline git ends the line with: a
    // directory's name may end in a space, and need not be UTF-8.
    let root = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    if root.is_empty() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(std::ffi::OsStr::from_bytes(root))))
}

/// True when `rel_path` is ignored by `worktree`'s ignore rules: an ignored path
/// appears in no `git status` listing, so without this everything under
/// `node_modules` would answer "tracked and unmodified".
///
/// The exit status is the whole result: 0 ignored, 1 not, anything else a real
/// failure. The `:(literal)` magic is deliberately absent, because `check-ignore`
/// rejects pathspec magic and its arguments are plain pathnames already; a tracked
/// file matching an ignore rule answers "not ignored".
pub(crate) fn path_is_ignored(worktree: &Path, rel_path: &str) -> Result<bool> {
    let wt = worktree.to_string_lossy();
    let output = git_program()
        .args(["-C", wt.as_ref(), "check-ignore", "-q", "--"])
        .arg(rel_path)
        .output()?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_failed(
            format!("git check-ignore failed for {rel_path}"),
            worktree,
            &output.stderr,
        )),
    }
}

fn parse_status_porcelain_z(raw: &[u8]) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut records = raw.split(|byte| *byte == 0).peekable();

    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }

        let index_status = char::from(record[0]);
        let worktree_status = char::from(record[1]);
        // Renames consume an extra NUL-delimited "old path" record: advance past it
        // unconditionally, so the next record is not misparsed as a top-level status.
        let is_rename = matches!(index_status, 'R' | 'C') || matches!(worktree_status, 'R' | 'C');
        // A non-UTF-8 source path is dropped the way a destination one is, leaving
        // the entry intact: the source is extra information about a reported change.
        let renamed_from = if is_rename {
            records
                .next()
                .and_then(|old| std::str::from_utf8(old).ok())
                .filter(|old| !old.is_empty())
                .map(std::string::ToString::to_string)
        } else {
            None
        };

        // Strict UTF-8: a lossy path would become an identifier for staging or
        // discarding that no longer matches the disk, so the entry is skipped.
        let path = match std::str::from_utf8(&record[3..]) {
            Ok(s) if !s.is_empty() => s.to_string(),
            Ok(_) => continue,
            Err(_) => {
                logger::debug("git status: skipping entry with non-UTF-8 path");
                continue;
            }
        };

        entries.push(StatusEntry {
            index_status,
            worktree_status,
            path,
            renamed_from,
        });
    }

    entries
}

fn parse_numstat_record<'a, I>(
    record: &[u8],
    records: &mut std::iter::Peekable<I>,
) -> Option<(String, DiffStat)>
where
    I: Iterator<Item = &'a [u8]>,
{
    let first_tab = record.iter().position(|byte| *byte == b'\t')?;
    let second_tab = record[first_tab + 1..]
        .iter()
        .position(|byte| *byte == b'\t')?
        + first_tab
        + 1;
    let stat = parse_numstat_line(std::str::from_utf8(record).ok()?)?;
    let path_bytes = &record[second_tab + 1..];

    // Strict UTF-8 for the same reason: a U+FFFD-substituted path would fail to
    // associate the stats with the right entry.
    if !path_bytes.is_empty() {
        let path = std::str::from_utf8(path_bytes).ok()?.to_string();
        return Some((path, stat));
    }

    // Rename record: two trailing NUL-delimited paths follow. Consume both
    // even on UTF-8 failure so the iterator stays aligned for the next record.
    let _old_path = records.next()?;
    let new_path = records.next()?;
    let path = std::str::from_utf8(new_path).ok()?.to_string();
    Some((path, stat))
}

/// Stage every named path in one git call.
///
/// Paths are fed on stdin as NUL-delimited records, so a batch is bounded by the
/// pipe rather than `ARG_MAX`, and `--literal-pathspecs` makes each a name rather
/// than a pathspec. An empty slice is refused, because git reads "no pathspec" as
/// "the whole index", which for [`unstage_files`] would unstage everything.
///
/// # Errors
///
/// Fails when a path may not be staged (with the sentence that says why), the slice is empty, or
/// `git add` fails.
pub fn stage_files(worktree_path: &Path, file_paths: &[String]) -> Result<()> {
    stage_with_report(worktree_path, file_paths).map(|_| ())
}

/// What a stage left out of the index on purpose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageReport {
    /// Repositories of their own inside a staged folder.
    pub left_out_repositories: usize,
    /// Worktrees of this repository inside a staged folder.
    pub left_out_worktrees: usize,
}

impl StageReport {
    /// True when something was left out, which a surface has to say.
    pub fn left_anything_out(&self) -> bool {
        self.left_out_repositories + self.left_out_worktrees > 0
    }

    /// What was left out, in words: "1 nested repository and 2 worktrees of
    /// this repository".
    pub fn left_out_words(&self) -> String {
        let plural = |count: usize, one: &str, many: &str| {
            let noun = if count == 1 { one } else { many };
            format!("{} {noun}", crate::model::group_thousands(count))
        };
        let mut parts = Vec::new();
        if self.left_out_repositories > 0 {
            parts.push(plural(
                self.left_out_repositories,
                "nested repository",
                "nested repositories",
            ));
        }
        if self.left_out_worktrees > 0 {
            parts.push(plural(
                self.left_out_worktrees,
                "worktree of this repository",
                "worktrees of this repository",
            ));
        }
        crate::model::join_words(&parts)
    }
}

/// Stage `file_paths`, and say what was left out.
///
/// Staging a folder stages exactly its files: `git add` on a folder would record
/// every repository inside it as a link, so those are found live and left out
/// with an `exclude` pathspec. A path that is itself a repository keeps git's
/// link behavior, except a worktree of this repository, which is refused.
///
/// # Errors
///
/// Fails when a path may not be staged (with the sentence that says why), the slice is empty, or
/// `git add` fails.
pub fn stage_with_report(worktree_path: &Path, file_paths: &[String]) -> Result<StageReport> {
    let plan = plan_stage(worktree_path, file_paths)?;
    // One path is the whole request: a path that must not be staged refuses
    // it before anything reaches the index.
    if let Some((_, prose)) = plan.refused.first() {
        return Err(anyhow::Error::new(Refusal::prose(prose.clone())));
    }
    run_stage_plan(worktree_path, &plan)?;
    Ok(plan.report)
}

/// What [`stage_partitioned`] did: the paths it staged, what it left out of
/// them on purpose, and each path it refused with the prose that says why.
#[derive(Debug, Default)]
pub struct StagePartition {
    /// The paths staged.
    pub staged: Vec<String>,
    /// What staging left out of those paths on purpose.
    pub report: StageReport,
    /// Each refused path, with the prose that says why.
    pub refused: Vec<(String, crate::prose::Prose)>,
}

/// Stage every path that may be staged and refuse the rest one by one, so a
/// folder holding nothing but repositories is refused with its own sentence
/// rather than failing the paths around it; nothing is staged when all are refused.
///
/// # Errors
///
/// Fails when the stage cannot be planned (git cannot be asked about the paths) or `git add` fails.
pub fn stage_partitioned(worktree_path: &Path, file_paths: &[String]) -> Result<StagePartition> {
    let plan = plan_stage(worktree_path, file_paths)?;
    if !plan.staged.is_empty() {
        run_stage_plan(worktree_path, &plan)?;
    }
    Ok(StagePartition {
        staged: plan.staged,
        report: plan.report,
        refused: plan.refused,
    })
}

/// A stage worked out before it runs: the paths to add, the repositories
/// inside them to leave out, and the paths refused with their sentences.
struct StagePlan {
    staged: Vec<String>,
    excludes: Vec<Vec<u8>>,
    report: StageReport,
    refused: Vec<(String, crate::prose::Prose)>,
}

fn plan_stage(worktree_path: &Path, file_paths: &[String]) -> Result<StagePlan> {
    if file_paths.is_empty() {
        return Err(anyhow!(
            "git add was asked to act on no files; git would read that as the whole index"
        ));
    }
    let mut plan = StagePlan {
        staged: Vec::new(),
        excludes: Vec::new(),
        report: StageReport::default(),
        refused: Vec::new(),
    };
    for path in file_paths {
        refuse_unplain_path(path, "stage")?;
        if let Some(prose) = stage_refusal_prose(worktree_path, path) {
            plan.refused.push((path.clone(), prose));
            continue;
        }
        let is_dir = fs::symlink_metadata(worktree_path.join(path)).is_ok_and(|meta| meta.is_dir());
        if !is_dir {
            plan.staged.push(path.clone());
            continue;
        }
        let inside = folding::folder_inside(worktree_path, path)?;
        if inside.repositories.is_empty() {
            plan.staged.push(path.clone());
            continue;
        }
        let (repositories, worktrees) = inside.counts();
        let own: Vec<Vec<u8>> = inside
            .repositories
            .into_iter()
            .map(|(rel, _)| exclude_spec(&rel))
            .collect();
        // Nothing but repositories: the stage would add nothing, so saying it
        // staged the folder would be a lie. A folder the index already holds files
        // of is a stage that has already happened, and only git can answer a dry run.
        if !inside.has_file
            && !index_holds_anything_in(worktree_path, path)?
            && !stages_anything(worktree_path, path, &own)?
        {
            plan.refused.push((
                path.clone(),
                nothing_in_folder_prose(path, repositories, worktrees, FolderAction::Stage),
            ));
            continue;
        }
        plan.report.left_out_repositories += repositories;
        plan.report.left_out_worktrees += worktrees;
        plan.excludes.extend(own);
        plan.staged.push(path.clone());
    }
    Ok(plan)
}

fn run_stage_plan(worktree_path: &Path, plan: &StagePlan) -> Result<()> {
    if plan.excludes.is_empty() {
        return run_pathspecs(
            worktree_path,
            &["add"],
            &plan.staged,
            PathspecMagic::AllLiteral,
            "git add",
        );
    }
    // Magic pathspecs, so no global literal flag: each path is `literal` on
    // its own, which keeps a name like a glob to itself all the same.
    let specs: Vec<Vec<u8>> = plan
        .staged
        .iter()
        .map(|path| format!(":(literal){path}").into_bytes())
        .chain(plan.excludes.iter().cloned())
        .collect();
    run_pathspecs(
        worktree_path,
        &["add"],
        &specs,
        PathspecMagic::PerSpec,
        "git add",
    )
}

/// The pathspec that leaves `rel` out, in its own bytes: the pathspec file is
/// NUL-delimited, so a name that is not UTF-8 is excluded as it is.
fn exclude_spec(rel: &[u8]) -> Vec<u8> {
    let mut spec = b":(exclude,literal)".to_vec();
    spec.extend_from_slice(rel);
    spec
}

/// True when the index holds any entry inside the folder `path`.
fn index_holds_anything_in(worktree_path: &Path, path: &str) -> Result<bool> {
    let output = git_program()
        .args([
            "--literal-pathspecs",
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "ls-files",
            "-z",
            "--",
        ])
        .arg(format!("{path}/"))
        .output()?;
    if !output.status.success() {
        return Err(git_failed(
            "git ls-files failed",
            worktree_path,
            &output.stderr,
        ));
    }
    Ok(!output.stdout.is_empty())
}

/// True when adding `path` without `excludes` would stage anything.
fn stages_anything(worktree_path: &Path, path: &str, excludes: &[Vec<u8>]) -> Result<bool> {
    let specs: Vec<Vec<u8>> = std::iter::once(format!(":(literal){path}").into_bytes())
        .chain(excludes.iter().cloned())
        .collect();
    // A dry run still takes the index lock, so it waits for another
    // program's like the stage it decides about.
    let lock = IndexLockWait::before_change(worktree_path);
    let out = run_pathspecs_output(
        worktree_path,
        &["add", "--dry-run"],
        &specs,
        PathspecMagic::PerSpec,
        "git add --dry-run",
        Some(&lock),
    )?;
    Ok(out.iter().any(|byte| !byte.is_ascii_whitespace()))
}

/// Unstage every named path in one git call. See [`stage_files`] for why the
/// paths travel on stdin and why an empty slice is refused.
///
/// # Errors
///
/// Fails when the slice is empty, git cannot be run, or `git reset` fails.
pub fn unstage_files(worktree_path: &Path, file_paths: &[String]) -> Result<()> {
    // No explicit `HEAD`: `git reset` defaults to it, and only that default copes
    // with a repository that has no commit yet, where a named revision is unknown
    // (measured on git 2.53).
    run_pathspec_batch(
        worktree_path,
        &["reset", "--quiet"],
        file_paths,
        "git reset",
    )
}

/// Refuse a worktree-relative path not in its plain spelling before it reaches git
/// or the filesystem: `x/..` names the whole worktree to `git add`, `reset`,
/// `checkout` and a delete.
fn refuse_unplain_path(path: &str, what: &str) -> Result<()> {
    if crate::model::is_lexically_normal_path(path) {
        Ok(())
    } else {
        Err(anyhow!(
            "refusing to {what} {path:?}: it is not a plain path inside the worktree"
        ))
    }
}

/// Why `path` must not be staged, as prose with the folder as a chip, or `None`
/// when it may be.
pub fn stage_refusal_prose(worktree_path: &Path, path: &str) -> Option<crate::prose::Prose> {
    let dir = worktree_path.join(path);
    folding::is_linked_worktree_dir(worktree_path, &dir).then(|| {
        crate::prose::Prose::new()
            .text("Folder ")
            .name(format!("{path}/"))
            .text(
                " is a worktree of this same repository; staging it would record a link to it, \
                 not its files. Manage it from the worktree manager.",
            )
    })
}

/// Why `path` must not be staged, or `None` when it may be: today a linked worktree
/// of this same repository, refused so the browser gets a refusal, not a git failure.
pub fn stage_refusal(worktree_path: &Path, path: &str) -> Option<String> {
    stage_refusal_prose(worktree_path, path).map(|prose| prose.plain())
}

fn run_pathspec_batch(
    worktree_path: &Path,
    subcommand: &[&str],
    file_paths: &[String],
    what: &str,
) -> Result<()> {
    if file_paths.is_empty() {
        return Err(anyhow!(
            "{what} was asked to act on no files; git would read that as the whole index"
        ));
    }
    for path in file_paths {
        refuse_unplain_path(path, "act on")?;
    }
    run_pathspecs(
        worktree_path,
        subcommand,
        file_paths,
        PathspecMagic::AllLiteral,
        what,
    )
}

/// How git reads the pathspecs a command is fed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathspecMagic {
    /// The global `--literal-pathspecs`: every spec is a plain path.
    AllLiteral,
    /// Each spec carries its own magic.
    PerSpec,
}

/// Run one git command that changes the index over pathspecs fed on stdin, read as
/// `magic` says, once another program's index lock has had its wait.
fn run_pathspecs<P: AsRef<[u8]>>(
    worktree_path: &Path,
    subcommand: &[&str],
    file_paths: &[P],
    magic: PathspecMagic,
    what: &str,
) -> Result<()> {
    let lock = IndexLockWait::before_change(worktree_path);
    run_pathspecs_output(
        worktree_path,
        subcommand,
        file_paths,
        magic,
        what,
        Some(&lock),
    )
    .map(|_| ())
}

/// One git command over pathspecs fed on stdin, answering its standard output;
/// `lock` is the wait a change to the index made, whose note a refusal carries.
fn run_pathspecs_output<P: AsRef<[u8]>>(
    worktree_path: &Path,
    subcommand: &[&str],
    file_paths: &[P],
    magic: PathspecMagic,
    what: &str,
    lock: Option<&IndexLockWait>,
) -> Result<Vec<u8>> {
    let wt = worktree_path.to_string_lossy();
    let mut args: Vec<&str> = Vec::new();
    if magic == PathspecMagic::AllLiteral {
        args.push("--literal-pathspecs");
    }
    args.extend_from_slice(&["-C", wt.as_ref()]);
    args.extend_from_slice(subcommand);
    args.extend_from_slice(&["--pathspec-from-file=-", "--pathspec-file-nul"]);
    let mut child = git_program()
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("{what} failed: could not write the file list to git"))?;
    let mut payload = Vec::new();
    for path in file_paths {
        payload.extend_from_slice(path.as_ref());
        payload.push(0);
    }
    // Written on a thread of its own: git may answer before reading the whole list,
    // or exit early (the worktree is gone), and a write ahead of the wait would
    // block or fail with a broken pipe, hiding git's own reason.
    let writer = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &payload));
    let output = child.wait_with_output()?;
    let written = writer
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the writer thread panicked")));
    if !output.status.success() {
        let error = git_failed(format!("{what} failed"), worktree_path, &output.stderr);
        return Err(match lock {
            Some(lock) => lock.explain(error, &output, None),
            None => error,
        });
    }
    written.map_err(|err| anyhow!("{what} failed: could not write the file list to git: {err}"))?;
    Ok(output.stdout)
}

#[cfg(test)]
pub(crate) fn stage_file(worktree_path: &Path, file_path: &str) -> Result<()> {
    stage_with_report(worktree_path, &[file_path.to_string()]).map(|_| ())
}

/// Unstages one file, keeping its working-tree changes.
///
/// # Errors
///
/// Fails when the path is not in its plain spelling, git cannot be run, or `git reset` fails.
pub fn unstage_file(worktree_path: &Path, file_path: &str) -> Result<()> {
    refuse_unplain_path(file_path, "unstage")?;
    let wt = worktree_path.to_string_lossy();
    let lock = IndexLockWait::before_change(worktree_path);
    let output = git_program()
        .args([
            "--literal-pathspecs",
            "-C",
            wt.as_ref(),
            "reset",
            "HEAD",
            "--",
            file_path,
        ])
        .output()?;
    if !output.status.success() {
        return Err(lock.explain(
            git_failed("git reset failed", worktree_path, &output.stderr),
            &output,
            None,
        ));
    }
    Ok(())
}

/// Refuse to delete a folder that holds nothing a delete would remove: only
/// repositories of their own (which the delete keeps) or files the repository
/// ignores, so reporting a deletion that did not happen is what this stops.
fn refuse_empty_untracked_folder(worktree_path: &Path, dir: &str) -> Result<folding::FolderInside> {
    let inside = folding::folder_inside(worktree_path, dir)?;
    if inside.deletable_files().next().is_some() {
        return Ok(inside);
    }
    // The bare repositories a delete keeps are repositories of their own too.
    let (repositories, worktrees) = inside.counts();
    Err(anyhow::Error::new(Refusal::prose(nothing_in_folder_prose(
        dir,
        repositories + inside.bare.len(),
        worktrees,
        FolderAction::Delete,
    ))))
}

/// Delete exactly what an untracked folder's row counted: its untracked,
/// not-ignored files, and the directories left empty by that.
///
/// `git clean -f -d` without `-x` keeps every ignored file, and without a second
/// `-f` it does not enter a repository of its own inside the folder (both measured
/// on git 2.53); `--literal-pathspecs` and `--` keep a glob-like name to itself.
fn clean_untracked_folder(
    worktree_path: &Path,
    dir: &str,
    inside: &folding::FolderInside,
) -> Result<()> {
    if !inside.bare.is_empty() {
        return delete_counted_files(worktree_path, dir, inside);
    }
    let output = git_program()
        .args([
            "--literal-pathspecs",
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "clean",
            "-f",
            "-d",
            "-q",
            "--",
        ])
        .arg(format!("{dir}/"))
        .output()?;
    if !output.status.success() {
        return Err(git_failed(
            "git clean failed",
            worktree_path,
            &output.stderr,
        ));
    }
    Ok(())
}

/// Delete exactly the files a folder holding a bare repository counted, and then
/// the directories that leaves empty, deepest first.
///
/// `git clean -d` cannot: git lists a bare repository's insides as untracked files,
/// and removes an untracked directory whole whatever exclude pathspec it is given
/// (measured on git 2.53). Each entry is removed and never followed through a
/// symlink; a directory goes only when nothing is left in it, and an empty
/// directory that held no file to begin with is left alone.
fn delete_counted_files(
    worktree_path: &Path,
    dir: &str,
    inside: &folding::FolderInside,
) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let mut parents: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
    for record in inside.deletable_files() {
        let path = worktree_path.join(std::ffi::OsStr::from_bytes(record));
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!("could not delete {}: {e}", path.display())),
        }
        // Every directory between the file and the folder, the folder included.
        let mut end = record.len();
        while let Some(slash) = record[..end].iter().rposition(|byte| *byte == b'/') {
            let parent = &record[..slash];
            if parent.len() < dir.len() {
                break;
            }
            parents.insert(parent.to_vec());
            end = slash;
        }
    }
    let mut parents: Vec<Vec<u8>> = parents.into_iter().collect();
    parents.sort_by_key(|parent| std::cmp::Reverse(parent.len()));
    for parent in parents {
        // Fails, harmlessly, on a directory something is still in.
        let _ = fs::remove_dir(worktree_path.join(std::ffi::OsStr::from_bytes(&parent)));
    }
    Ok(())
}

/// What the user confirmed they were deleting for a folder row, so the delete does
/// not do something else if the folder changed kind before the confirm landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmedEntry {
    /// One file: deleted when untracked, restored from HEAD when tracked.
    File,
    /// An ordinary folder: its untracked files are cleaned, ignored files and
    /// repositories kept; `files` is how many the user was told would go, and the
    /// delete refuses when more would go now, taking fewer without asking again.
    Folder {
        /// How many files the user was told would go.
        files: usize,
    },
    /// A repository of its own: removed whole, history included.
    Repository,
}

/// Why a git action was refused on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalKind {
    /// Refused on its merits (`422 refused`).
    Refused,
    /// The target on disk changed since the client last read it (`409 changed`,
    /// subject `file`).
    Changed,
}

/// A git action refused on purpose, with prose that says why: a delete of an
/// entry that is no longer what the user confirmed, or a folder action that would
/// do nothing.
#[derive(Debug)]
pub struct Refusal {
    kind: RefusalKind,
    prose: crate::prose::Prose,
}

impl Refusal {
    /// Build a refusal on its merits (`422 refused`) from structured prose.
    pub fn prose(prose: crate::prose::Prose) -> Self {
        Self {
            kind: RefusalKind::Refused,
            prose,
        }
    }

    /// Build a refusal because the target changed since the client looked
    /// (`409 changed`, subject `file`).
    pub fn changed(prose: crate::prose::Prose) -> Self {
        Self {
            kind: RefusalKind::Changed,
            prose,
        }
    }

    /// Whether this refusal is on its merits or because the target changed.
    pub fn kind(&self) -> RefusalKind {
        self.kind
    }

    /// The structured prose carrying this refusal's sentence and name chips.
    pub fn as_prose(&self) -> &crate::prose::Prose {
        &self.prose
    }

    /// The prose segments of this refusal with `worktree` redacted out.
    pub fn redacted(&self, worktree: &Path, canonical: Option<&Path>) -> crate::prose::Prose {
        redact_prose(&self.prose, worktree, canonical)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.prose.plain())
    }
}

impl std::error::Error for Refusal {}

/// Why [`discard_classify`] refused a discard before any git or filesystem write.
#[derive(Debug)]
pub enum DiscardClassifyError {
    /// The path is empty or not lexically normal inside the worktree.
    InvalidPath(crate::prose::Prose),
    /// The path has no unstaged change git lists.
    NotChanged(crate::prose::Prose),
    /// Discarding is refused on its merits (e.g. staged-only or inside a nested `.git`).
    Refused(crate::prose::Prose),
}

impl DiscardClassifyError {
    /// The structured prose carrying this refusal's sentence and name chips.
    pub fn as_prose(&self) -> &crate::prose::Prose {
        match self {
            Self::InvalidPath(p) | Self::NotChanged(p) | Self::Refused(p) => p,
        }
    }
}

impl std::fmt::Display for DiscardClassifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath(p) | Self::NotChanged(p) | Self::Refused(p) => {
                f.write_str(&p.plain())
            }
        }
    }
}

impl std::error::Error for DiscardClassifyError {}

/// A git failure in a worktree whose `index.lock` was there before git ran and is
/// still there after it exited.
#[derive(Debug)]
pub struct IndexLocked {
    note: crate::prose::Prose,
}

impl IndexLocked {
    /// The user-facing lock explanation with `worktree` redacted out.
    pub fn redacted_note(&self, worktree: &Path, canonical: Option<&Path>) -> crate::prose::Prose {
        redact_prose(&self.note, worktree, canonical)
    }

    /// That the index is locked, then what the person can do about the lock.
    pub fn sentence(&self) -> crate::prose::Prose {
        crate::prose::Prose::new()
            .text("the worktree's index is locked. ")
            .then(self.note.clone())
    }
}

impl std::fmt::Display for IndexLocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence().plain())
    }
}

impl std::error::Error for IndexLocked {}

/// Redact `worktree` (and its canonical form) from every segment of `prose`.
pub fn redact_prose(
    prose: &crate::prose::Prose,
    worktree: &Path,
    canonical: Option<&Path>,
) -> crate::prose::Prose {
    let segments: Vec<_> = prose
        .segments()
        .iter()
        .map(|seg| match seg {
            crate::prose::ProseSegment::Text(text) => crate::prose::ProseSegment::Text(
                redact_resolved_worktree_path(text, worktree, canonical),
            ),
            crate::prose::ProseSegment::Name { name, quoted } => crate::prose::ProseSegment::Name {
                name: redact_resolved_worktree_path(name, worktree, canonical),
                quoted: *quoted,
            },
        })
        .collect();
    crate::prose::Prose::from_segments(segments)
}

/// Whether git tracks a path being discarded: an untracked one is deleted, a
/// tracked one restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileTracking {
    /// Not in git: discarding deletes it.
    Untracked,
    /// In git: discarding restores it.
    Tracked,
}

/// [`discard_confirmed`] with nothing confirmed, cleared for any path, for its own
/// tests; every real caller goes through a claim and a clearance.
#[cfg(test)]
pub(crate) fn discard_file(
    worktree_path: &Path,
    file_path: &str,
    tracking: FileTracking,
) -> Result<()> {
    discard_confirmed(worktree_path, file_path, tracking, None, || {
        Ok(crate::destructive::Cleared::any_for_tests())
    })
    .map(|_| ())
}

/// Why the Changes pane does not delete folder `path`, a worktree of the same
/// repository, and what removes it: `git worktree remove`, which works for a
/// worktree whoever made it, and makes git forget it too.
pub fn linked_worktree_not_deleted_prose(path: &str) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("Folder ")
        .name(format!("{path}/"))
        .text(
            " is a worktree of this same repository, not a repository of its own, so the \
             Changes pane does not delete it. If you no longer want it, remove it with ",
        )
        .name("git worktree remove")
        .text(", which makes git forget it too.")
}

/// Discard `file_path`, refusing when a folder is no longer what the user confirmed.
///
/// The kind of an untracked folder is re-derived from git at the moment of
/// deleting and compared with `confirmed`: a folder that became a repository, or
/// the reverse, is refused with a sentence asking the user to look again, as is
/// one holding more files than the user was told; fewer is deleted. With nothing
/// confirmed a plain file is discarded and any directory refused.
///
/// Answers how many files went. A folder or repository is deleted only with a
/// clearance for exactly that path (see [`crate::destructive`]), asked for right
/// before anything goes; a refusal comes back as [`crate::destructive::Refused`].
///
/// # Errors
///
/// Fails when the path is not plain, resolves to the worktree or into `.git`, is not what the user
/// confirmed, the clearance is refused, or the removal or checkout fails.
pub fn discard_confirmed<'c>(
    worktree_path: &Path,
    file_path: &str,
    tracking: FileTracking,
    confirmed: Option<ConfirmedEntry>,
    clear: impl FnOnce() -> std::result::Result<
        crate::destructive::Cleared<'c>,
        crate::destructive::Refused,
    >,
) -> Result<usize> {
    refuse_unplain_path(file_path, "discard")?;
    let (root, entry) = refuse_root_or_git(worktree_path, file_path)?;
    if tracking == FileTracking::Untracked {
        return discard_untracked(
            worktree_path,
            file_path,
            root.as_deref(),
            entry.as_deref(),
            confirmed,
            clear,
        );
    }
    // A tracked path is one file restored from HEAD; a folder confirmation
    // for it means the row the user saw is not what is there now.
    if matches!(
        confirmed,
        Some(ConfirmedEntry::Folder { .. } | ConfirmedEntry::Repository)
    ) {
        return Err(anyhow::Error::new(Refusal::changed(
            crate::prose::Prose::new()
                .text("Entry ")
                .name(file_path)
                .text(
                    " changed since you looked: it is now a tracked file. Nothing was discarded; \
                     refresh the changes and look again before discarding it.",
                ),
        )));
    }
    refuse_ancestors_in_the_way(worktree_path, file_path)?;
    let full = worktree_path.join(file_path);
    match fs::symlink_metadata(&full) {
        Ok(meta) if meta.file_type().is_symlink() => {
            clear().map_err(anyhow::Error::new)?.require(&full)?;
        }
        Ok(meta) if meta.is_dir() => {
            return Err(anyhow::Error::new(Refusal::prose(
                crate::prose::Prose::new()
                    .text("Path ")
                    .name(file_path)
                    .text(
                        " is now a folder, so dux did not restore the file over it. Move or \
                         delete the folder first if you mean to; nothing was deleted.",
                    ),
            )));
        }
        _ => {}
    }
    let lock = IndexLockWait::before_change(worktree_path);
    let output = tree_move(worktree_path, TreeMove::Checkout)
        // The path is a path, never a glob or magic pathspec.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["--", file_path])
        .output()?;
    if !output.status.success() {
        return Err(lock.explain(
            git_failed("git checkout failed", worktree_path, &output.stderr),
            &output,
            None,
        ));
    }
    Ok(1)
}

/// The worktree `worktree_path` resolved and the location of the entry `file_path`
/// names, refusing when that entry is the worktree itself or lies inside `.git`.
///
/// # Errors
///
/// Fails when the entry resolves to the worktree itself or into `.git`.
fn refuse_root_or_git(
    worktree_path: &Path,
    file_path: &str,
) -> Result<(Option<PathBuf>, Option<PathBuf>)> {
    // Whatever the path's text says, a discard never lands on the worktree itself or
    // on anything inside `.git`. The parent is resolved with the entry's own name put
    // back, because canonicalizing the whole path would follow a link at the end.
    let entry_location = |path: &Path| -> Option<PathBuf> {
        let name = path.file_name()?;
        let parent = path.parent()?.canonicalize().ok()?;
        Some(parent.join(name))
    };
    let target = worktree_path.join(file_path);
    let root = worktree_path.canonicalize().ok();
    let entry = entry_location(&target);
    let lands_on_root = matches!((&root, &entry), (Some(root), Some(entry)) if root == entry);
    let lands_in_git = match (&root, &entry) {
        (Some(root), Some(entry)) => entry.strip_prefix(root).is_ok_and(has_git_component),
        _ => false,
    };
    if lands_on_root || lands_in_git {
        return Err(anyhow::Error::new(Refusal::prose(
            crate::prose::Prose::new()
                .text("Cannot discard ")
                .name(file_path)
                .text(" because it resolves to this working copy itself or inside its ")
                .name(".git")
                .text(" directory. Nothing was discarded."),
        )));
    }
    Ok((root, entry))
}

/// [`discard_confirmed`] for an untracked `file_path` whose entry resolves to `entry`
/// in the worktree resolved as `root`: a file or link is deleted, and a folder or
/// repository only as `confirmed` names it.
///
/// # Errors
///
/// Fails when the entry lies outside the worktree, is not what the user confirmed,
/// the clearance is refused, or the removal fails.
fn discard_untracked<'c>(
    worktree_path: &Path,
    file_path: &str,
    root: Option<&Path>,
    entry: Option<&Path>,
    confirmed: Option<ConfirmedEntry>,
    clear: impl FnOnce() -> std::result::Result<
        crate::destructive::Cleared<'c>,
        crate::destructive::Refused,
    >,
) -> Result<usize> {
    let full = worktree_path.join(file_path);
    // Defence in depth before a destructive remove: the entry's own location (its
    // parent resolved, so a symlinked parent that escapes is caught) must lie in the
    // worktree; a link at the end is not followed, so deleting it removes the link.
    let inside = matches!((root, entry), (Some(root), Some(entry)) if entry.starts_with(root));
    if root.is_some() && entry.is_none() {
        // The parent could not be resolved, most often because the folder the
        // file was in is gone: that is "no longer there", not an escape.
        return Err(anyhow::Error::new(Refusal::changed(
            crate::prose::Prose::new()
                .text("File ")
                .name(file_path)
                .text(
                    " is no longer there, or its folder is no longer in this working copy. \
                     Nothing was deleted; refresh the changes and look again.",
                ),
        )));
    }
    if !inside {
        return Err(anyhow::Error::new(Refusal::prose(
            crate::prose::Prose::new()
                .text("Cannot delete ")
                .name(file_path)
                .text(" because it resolves outside this working copy. Nothing was deleted."),
        )));
    }
    // `symlink_metadata`, so a link to a directory is removed as the link.
    let meta = fs::symlink_metadata(&full)?;
    let changed = |now: &str| {
        anyhow::Error::new(Refusal::changed(
            crate::prose::Prose::new()
                .text("Folder ")
                .name(format!("{file_path}/"))
                .text(format!(
                    " changed since you looked: it is now {now}. Nothing was deleted; refresh \
                     the changes and look again before deleting it."
                )),
        ))
    };
    if meta.is_dir() {
        return delete_untracked_directory(worktree_path, file_path, confirmed, clear);
    }
    match confirmed {
        // No confirmation is what an older client sends for a file. A symbolic link
        // is cleared first, judged at its own path: an agent's folder or a project's
        // repository can be the link itself.
        None | Some(ConfirmedEntry::File) => {
            if meta.file_type().is_symlink() {
                clear().map_err(anyhow::Error::new)?.require(&full)?;
            }
            fs::remove_file(&full)?;
        }
        Some(ConfirmedEntry::Folder { .. } | ConfirmedEntry::Repository) => {
            return Err(changed("a file, not a folder"));
        }
    }
    Ok(1)
}

/// [`discard_untracked`] for a directory: it goes only when `confirmed` names
/// what it is, re-derived now from git, and a folder only when it holds no more
/// files than the user was told.
///
/// # Errors
///
/// Fails when the directory is not what the user confirmed, is a linked
/// worktree, the clearance is refused, or the removal fails.
fn delete_untracked_directory<'c>(
    worktree_path: &Path,
    file_path: &str,
    confirmed: Option<ConfirmedEntry>,
    clear: impl FnOnce() -> std::result::Result<
        crate::destructive::Cleared<'c>,
        crate::destructive::Refused,
    >,
) -> Result<usize> {
    let full = worktree_path.join(file_path);
    let changed = |now: &str| {
        anyhow::Error::new(Refusal::changed(
            crate::prose::Prose::new()
                .text("Folder ")
                .name(format!("{file_path}/"))
                .text(format!(
                    " changed since you looked: it is now {now}. Nothing was deleted; refresh \
                     the changes and look again before deleting it."
                )),
        ))
    };
    // A directory goes only when the delete names what it is: a request that says
    // nothing must not clean a folder nobody was shown.
    let (whole_repository, promised) = match confirmed {
        Some(ConfirmedEntry::Folder { files }) => (false, files),
        Some(ConfirmedEntry::Repository) => (true, 0),
        Some(ConfirmedEntry::File) => return Err(changed("a folder, not one file")),
        None => {
            return Err(anyhow::Error::new(Refusal::prose(
                crate::prose::Prose::new()
                    .text("Folder ")
                    .name(format!("{file_path}/"))
                    .text(
                        " is deleted only when the delete names it as a folder. Refresh the \
                         changes and delete it from its own row.",
                    ),
            )));
        }
    };
    // Re-derived now from git the way the listing decided it: a folder that only
    // looks like a repository must be cleaned, not removed whole.
    match untracked_directory_kind(worktree_path, file_path)? {
        UntrackedDirectoryKind::LinkedWorktree => Err(anyhow::Error::new(Refusal::prose(
            linked_worktree_not_deleted_prose(file_path),
        ))),
        // A repository of its own is one row, and deleting it removes
        // it whole, history included; both surfaces' dialogs say so.
        UntrackedDirectoryKind::Repository => {
            if !whole_repository {
                return Err(changed("a repository of its own, with a history"));
            }
            clear().map_err(anyhow::Error::new)?.require(&full)?;
            fs::remove_dir_all(&full)?;
            Ok(0)
        }
        UntrackedDirectoryKind::Folder => {
            if whole_repository {
                return Err(changed("an ordinary folder, not a repository"));
            }
            let inside = refuse_empty_untracked_folder(worktree_path, file_path)?;
            let going = inside.deletable_files().count();
            if going > promised {
                return Err(anyhow::Error::new(Refusal::changed(
                    crate::prose::Prose::new()
                        .text("Folder ")
                        .name(format!("{file_path}/"))
                        .text(format!(
                            " changed since you looked: it now holds {}, more than the {promised} \
                             you agreed to delete. Nothing was deleted; refresh the changes and \
                             look again before deleting it.",
                            crate::model::count_words(going, "file", "files"),
                        )),
                )));
            }
            clear().map_err(anyhow::Error::new)?.require(&full)?;
            clean_untracked_folder(worktree_path, file_path, &inside)?;
            Ok(going)
        }
    }
}

/// Refuse a restore of `file_path` that would make git remove an ancestor that
/// is now a file or a link to make room for the folder the file lives in.
///
/// # Errors
///
/// Fails, naming the ancestor, when one is a file or a link.
fn refuse_ancestors_in_the_way(worktree_path: &Path, file_path: &str) -> Result<()> {
    // Checked right before git runs: `git checkout -- <path>` makes room by removing
    // whatever stands in its way, and none of that was confirmed: an ancestor that is
    // now a file or link, or the path as a folder, is refused; a link needs a clearance.
    let mut ancestor = PathBuf::new();
    let components: Vec<_> = Path::new(file_path).components().collect();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        ancestor.push(component);
        let Ok(meta) = fs::symlink_metadata(worktree_path.join(&ancestor)) else {
            // Missing: git makes the folder, removing nothing.
            break;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            let what = if meta.file_type().is_symlink() {
                "a link"
            } else {
                "a file"
            };
            return Err(anyhow::Error::new(Refusal::prose(
                crate::prose::Prose::new()
                    .text("Path ")
                    .name(ancestor.display().to_string())
                    .text(format!(" is now {what}, so dux did not restore "))
                    .name(file_path)
                    .text(
                        " beneath it (git would remove it to make room). Move it first if you \
                         mean to; nothing was deleted.",
                    ),
            )));
        }
    }
    Ok(())
}

/// Classify a discard request against the worktree's LIVE git status and return
/// whether the target file is untracked: the tracked/untracked distinction must
/// be derived at the moment of the action, never trusted from a client flag or an
/// earlier snapshot, because it can change between the offer and the confirm.
///
/// A staged file cannot be discarded (unstage it first), and one with no
/// working-tree change has nothing to discard; both are errors.
///
/// # Errors
///
/// Fails when the path is not plain, git status cannot be read, the file is staged, or it has no
/// working-tree change.
pub fn discard_classify(worktree_path: &Path, path: &str) -> Result<bool> {
    if path.is_empty() {
        return Err(anyhow::Error::new(DiscardClassifyError::InvalidPath(
            crate::prose::Prose::new()
                .text("Name a file path inside this working copy to discard."),
        )));
    }
    if !crate::model::is_lexically_normal_path(path) {
        return Err(anyhow::Error::new(DiscardClassifyError::InvalidPath(
            crate::prose::Prose::new()
                .text("Cannot discard ")
                .name(path)
                .text(
                    " because it is not a plain path inside this working copy. Choose a changed \
                     file from the list and try again.",
                ),
        )));
    }
    let (staged, unstaged) = changed_files_for_decisions(worktree_path)?;
    // A path inside a folded folder is answered for by that folder's row, but only
    // a path git itself lists there is a change: an ignored, missing or nested-repo
    // child must not be reached through the folder, so git confirms it first.
    let asked = [path.to_string()];
    let confirmed = |files: &[crate::model::ChangedFile], side| -> Result<bool> {
        Ok(rows_answering(worktree_path, files, side, &asked)?.contains(path))
    };
    let staged_row = crate::model::listing_row_for(&staged, path);
    let unstaged_row = crate::model::listing_row_for(&unstaged, path);
    let under_a_folder = staged_row.is_some_and(|row| row.path != path)
        || unstaged_row.is_some_and(|row| row.path != path);
    let staged_row = match staged_row {
        Some(row) if row.path != path && !confirmed(&staged, ChangesSide::Staged)? => None,
        other => other,
    };
    let unstaged_row = match unstaged_row {
        Some(row) if row.path != path && !confirmed(&unstaged, ChangesSide::Unstaged)? => None,
        other => other,
    };
    // A file inside a bare repository's git directory is listed as a plain file and
    // a folder delete keeps it, so it is not discarded through the folder either.
    if under_a_folder
        && let Some(repository) =
            folding::git_directory_above(worktree_path, path, &mut HashMap::new())
    {
        return Err(anyhow::Error::new(DiscardClassifyError::Refused(
            crate::prose::Prose::new()
                .text("File ")
                .name(path)
                .text(" is inside ")
                .name(format!("{repository}/"))
                .text(", a repository's own git directory, which a delete keeps. Nothing was discarded."),
        )));
    }
    if under_a_folder && staged_row.is_none() && unstaged_row.is_none() {
        return Err(anyhow::Error::new(DiscardClassifyError::NotChanged(
            crate::prose::Prose::new().text("File ").name(path).text(
                " is not a change git lists; it may be ignored, missing, or inside a \
                     repository of its own. Refresh the changes and try again.",
            ),
        )));
    }
    // Reject a staged file with no separate unstaged change; both surfaces say
    // "Unstage the file first to discard changes." for this case.
    if staged_row.is_some() && unstaged_row.is_none() {
        return Err(anyhow::Error::new(DiscardClassifyError::Refused(
            crate::prose::Prose::new().text("Unstage the file first to discard changes."),
        )));
    }
    match unstaged_row {
        Some(file) => Ok(file.status == "?"),
        None => Err(anyhow::Error::new(DiscardClassifyError::NotChanged(
            crate::prose::Prose::new()
                .text("No unstaged changes to discard for ")
                .name(path)
                .text(". Refresh the changes and try again."),
        ))),
    }
}

/// The typed outcome of [`commit_preflight`], the one decision both surfaces share:
/// stable CODES rather than user-facing strings, so each surface renders its own
/// copy without the wording being pinned in core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitPreflight {
    /// The message is empty or whitespace-only.
    EmptyMessage,
    /// The message is fine but nothing is staged, checked against LIVE status so the
    /// decision matches the worktree at commit time.
    NothingStaged,
    /// A real message and at least one staged change: safe to commit.
    Ready,
}

/// Decide whether a commit may proceed from live git status, using the same
/// empty-message and nothing-staged rules for TUI and web callers.
pub fn commit_preflight(worktree_path: &Path, message: &str) -> CommitPreflight {
    if message.trim().is_empty() {
        return CommitPreflight::EmptyMessage;
    }
    match changed_files_for_decisions(worktree_path) {
        Ok((staged, _unstaged)) if staged.is_empty() => CommitPreflight::NothingStaged,
        // A status error is not a preflight refusal: fall through and let `git commit`
        // surface it, rather than wrongly blocking a valid commit.
        _ => CommitPreflight::Ready,
    }
}

/// Replace the worktree's absolute path with `.` wherever it appears in text bound
/// for a user-facing message, so a browser on another machine reads the actionable
/// part; the full text still goes to `dux.log`.
///
/// The match is literal but must land on a path boundary, preceded by the start of
/// the text, whitespace, a quote or path-opening punctuation, and followed by a
/// separator, the opening quote, or the end: agent worktrees are siblings like
/// `proj/agent` and `proj/agent-2`, and a plain replace renders the second as
/// `.-2/f.rs`, an invented path rather than a hidden one.
///
/// A space or comma is not a boundary because a filename may contain either, and a
/// trailing separator on the worktree path is ignored rather than doubled. This
/// strips only the path as given; [`redact_resolved_worktree_path`] also strips
/// the resolved one.
pub fn redact_worktree_path(text: &str, worktree_path: &Path) -> String {
    redact_resolved_worktree_path(text, worktree_path, None)
}

/// [`redact_worktree_path`] that also strips `canonical`, the worktree's resolved
/// path, so git's text reads `./` either way; resolving is filesystem I/O, so the
/// caller does it off-thread and passes the answer, `None` when it could not.
pub fn redact_resolved_worktree_path(
    text: &str,
    worktree_path: &Path,
    canonical: Option<&Path>,
) -> String {
    let mut forms: Vec<String> = [Some(worktree_path), canonical]
        .into_iter()
        .flatten()
        .map(|path| {
            let path = path.to_string_lossy();
            path.strip_suffix('/').unwrap_or(&path).to_string()
        })
        .filter(|form| !form.is_empty() && form != "/")
        .collect();
    // The longer form first, so neither is ever stripped out of the other.
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    forms.dedup();
    forms
        .iter()
        .fold(text.to_string(), |text, form| strip_path(&text, form))
}

/// One pass of [`redact_worktree_path`] for one spelling of the worktree.
fn strip_path(text: &str, wt: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(wt) {
        let after = &rest[at + wt.len()..];
        let before = rest[..at].chars().next_back();
        // The quote that OPENED this path, if any, closes it too.
        let opening_quote = before.filter(|c| *c == '\'' || *c == '"');
        let starts_a_path = before.is_none_or(|c| {
            c.is_whitespace() || matches!(c, '\'' | '"' | '(' | '[' | '<' | '=' | ':')
        });
        let next = after.chars().next();
        // A boundary is a separator, the closing quote, or the end; anything else
        // means a DIFFERENT path that merely starts the same, which must stay whole.
        let at_boundary = match next {
            None | Some('/') => true,
            Some(c) => Some(c) == opening_quote,
        };
        if starts_a_path && at_boundary {
            out.push_str(&rest[..at]);
            out.push('.');
        } else {
            out.push_str(&rest[..at + wt.len()]);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// How long a change to the index waits for another git program's
/// `index.lock` to go before it runs anyway.
const INDEX_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How often that wait looks again.
const INDEX_LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// A lock older than this is more likely left over from a crash than held by
/// a git program that is still running.
const LEFTOVER_LOCK_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// Where git takes `worktree`'s index lock, resolved by git so a linked worktree's
/// lives in its own admin folder, `None` when git cannot say; a lock inside the
/// worktree is re-rooted onto `worktree` as given, so the sentences read `./`.
fn index_lock_path(worktree: &Path) -> Option<PathBuf> {
    let path = git_index_lock_path(worktree)?;
    let inside = fs::canonicalize(worktree)
        .ok()
        .and_then(|canonical| path.strip_prefix(canonical).ok().map(Path::to_path_buf));
    Some(inside.map_or(path, |inside| worktree.join(inside)))
}

/// The lock's path as `git rev-parse --git-path` resolves it.
fn git_index_lock_path(worktree: &Path) -> Option<PathBuf> {
    let output = git_program()
        .args(["-C"])
        .arg(worktree)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index.lock",
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = path_from_git_output(&output.stdout);
    (!path.as_os_str().is_empty()).then_some(path)
}

/// The wait a change to the index makes before it runs, and what its lock means if
/// git refuses anyway.
///
/// dux's own work takes its turn in the worktree's lane, so a lock found here is
/// another program's; the change waits up to [`INDEX_LOCK_WAIT`] and then runs git
/// exactly once, never again after a refusal, because a hook may already have run.
pub(crate) struct IndexLockWait {
    lock: Option<PathBuf>,
}

impl IndexLockWait {
    /// Wait for `worktree`'s index lock to go, up to [`INDEX_LOCK_WAIT`].
    pub(crate) fn before_change(worktree: &Path) -> Self {
        let lock = index_lock_path(worktree);
        if let Some(path) = &lock
            && path.exists()
        {
            let started = std::time::Instant::now();
            while path.exists() && started.elapsed() < INDEX_LOCK_WAIT {
                std::thread::sleep(INDEX_LOCK_POLL);
            }
            let outcome = if path.exists() {
                "it was still there, so git runs anyway"
            } else {
                "it cleared"
            };
            logger::info(&format!(
                "waited {}ms for {} before changing the index of {}: {outcome}",
                started.elapsed().as_millis(),
                path.display(),
                worktree.display()
            ));
        }
        Self { lock }
    }

    /// The lock's location, for a listing stopped at its deadline, which has
    /// no wait of its own to make.
    fn unwaited(worktree: &Path) -> Self {
        Self {
            lock: index_lock_path(worktree),
        }
    }

    /// The sentence a change git refused adds when the lock is there right after:
    /// another program is using the worktree, or the lock may be a crash's leftover.
    fn refusal_note(&self) -> Option<crate::prose::Prose> {
        let path = self.lock.as_ref()?;
        let meta = fs::symlink_metadata(path).ok()?;
        let old = meta
            .modified()
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > LEFTOVER_LOCK_AGE);
        Some(if old {
            leftover_lock_prose(path)
        } else {
            crate::prose::Prose::new().text(
                "Another git program, such as the agent, a terminal or an editor, is using this \
                 worktree right now. Wait for it to finish, then try again.",
            )
        })
    }

    /// The leftover-lock sentence, only for a lock over a minute old: a listing's git
    /// takes no lock, so a fresh one is another program's at work.
    fn leftover_note(&self) -> Option<String> {
        let path = self.lock.as_ref()?;
        let age = fs::symlink_metadata(path)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        (age > LEFTOVER_LOCK_AGE).then(|| leftover_lock_prose(path).plain())
    }

    /// An [`IndexLocked`] in place of `error` when git stopped on the lock, taken
    /// before git ran or while it ran, and the lock is still there; `error` itself
    /// otherwise. `redact` strips the worktree path.
    pub(crate) fn explain(
        &self,
        error: anyhow::Error,
        output: &std::process::Output,
        redact: Option<&Path>,
    ) -> anyhow::Error {
        let Some(lock) = &self.lock else {
            return error;
        };
        if !stopped_by_index_lock(lock, output) {
            return error;
        }
        let Some(note) = self.refusal_note() else {
            return error;
        };
        match error
            .chain()
            .find_map(|layer| layer.downcast_ref::<crate::command_output::CommandFailed>())
        {
            Some(failed) => failed.log_whole(),
            None => logger::warn(&format!(
                "git stopped on {}: {error:#}; what it printed: {}",
                lock.display(),
                String::from_utf8_lossy(&output.stderr).trim_end()
            )),
        }
        let note = match redact {
            Some(worktree) => {
                redact_prose(&note, worktree, fs::canonicalize(worktree).ok().as_deref())
            }
            None => note,
        };
        anyhow::Error::new(IndexLocked { note })
    }
}

/// Whether git's own message names `lock`. git refuses on the lock file with
/// exit code 128 from most commands and 1 from a merge, so the code tells
/// nothing; a failure with another cause (a hook, a bad option) does not name
/// the lock even when one is there at the same time.
fn stopped_by_index_lock(lock: &Path, output: &std::process::Output) -> bool {
    let said = String::from_utf8_lossy(&output.stderr);
    [Some(lock.to_path_buf()), fs::canonicalize(lock).ok()]
        .into_iter()
        .flatten()
        .any(|path| said.contains(path.to_string_lossy().as_ref()))
}

/// What to do about an index lock over a minute old, which may be a crash's leftover;
/// dux never deletes it, because whether a git program still runs is the user's to know.
fn leftover_lock_prose(path: &Path) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text(
            "The lock file has been there for over a minute, so it may be left over from a git \
             program that crashed. If nothing is using git in this worktree, delete ",
        )
        .name(path.display().to_string())
        .text(" and try again.")
}

/// A git failure whose cause dux tells from the repository's state or from a
/// typed outcome, said in dux's own words with none of git's output.
#[derive(Debug)]
pub struct KnownCause {
    sentence: crate::prose::Prose,
}

impl KnownCause {
    /// What happened and what the person can do, as one or more sentences.
    pub fn sentence(&self) -> &crate::prose::Prose {
        &self.sentence
    }

    /// `branch` and origin's copy of it each hold commits the other lacks, so a
    /// fast-forward cannot bring them together.
    fn diverged(branch: &str, divergence: &Divergence) -> Self {
        let commits = |count: u32| {
            if count == 1 {
                "1 commit".to_string()
            } else {
                format!("{count} commits")
            }
        };
        Self {
            sentence: crate::prose::Prose::new()
                .quoted(branch)
                .text(format!(
                    " has {} that origin lacks and origin has {} that ",
                    commits(divergence.local_only),
                    commits(divergence.origin_only)
                ))
                .quoted(branch)
                .text(
                    " lacks, so nothing was pulled. To bring in origin's commits, open a \
                     terminal in this checkout and merge ",
                )
                .name(format!("origin/{branch}"))
                .text(" into ")
                .quoted(branch)
                .text(", or rebase ")
                .quoted(branch)
                .text(" onto ")
                .name(format!("origin/{branch}"))
                .text("."),
        }
    }

    /// The person's configuration sends `branch`'s `moving` elsewhere than
    /// origin's branch of its own name, by `elsewhere`, so nothing was moved.
    fn foreign_remote(branch: &str, elsewhere: &Elsewhere, moving: RemoteMove) -> Self {
        let (doing, done, capital) = match moving {
            RemoteMove::Push => ("push", "pushed", "Push"),
            RemoteMove::Pull => ("pull", "pulled", "Pull"),
        };
        let origins = format!("origin/{branch}");
        let said = match elsewhere {
            Elsewhere::Tracks(tracked) => crate::prose::Prose::new()
                .quoted(branch)
                .text(" tracks ")
                .name(tracked),
            Elsewhere::PushesTo(remote) => crate::prose::Prose::new()
                .text("Your git configuration sends the pushes of ")
                .quoted(branch)
                .text(" to ")
                .name(remote),
            Elsewhere::PushesAs(remote_ref) => crate::prose::Prose::new()
                .text("Your git configuration pushes ")
                .quoted(branch)
                .text(" to ")
                .name(remote_ref)
                .text(" on origin"),
        };
        Self {
            sentence: said
                .text(format!(", and dux would {doing} "))
                .name(origins.clone())
                .text(format!(
                    " instead, so nothing was {done}. {capital} it with git in a terminal in \
                     this worktree, or change that configuration to "
                ))
                .name(origins)
                .text(format!(" and {doing} from dux again.")),
        }
    }

    /// `branch` tracks nothing, so a pull has nothing set to pull from.
    fn no_upstream_to_pull(branch: &str) -> Self {
        let origins = format!("origin/{branch}");
        Self {
            sentence: crate::prose::Prose::new()
                .quoted(branch)
                .text(
                    " has no upstream set, so there is nothing set to pull from and nothing was \
                     pulled. Set its upstream to ",
                )
                .name(origins)
                .text(" with git, or pull with git in a terminal in this worktree."),
        }
    }

    /// `command` ran past the `[git] network_timeout_seconds` bound and was stopped.
    fn timed_out(command: &str, timeout: std::time::Duration) -> Self {
        Self {
            sentence: crate::prose::Prose::new()
                .name(command)
                .text(format!(
                    " did not finish within {}, so dux stopped it. Check the connection to \
                     origin and try again, or give it longer with ",
                    crate::duration_text::seconds_phrase(timeout)
                ))
                .name("network_timeout_seconds")
                .text(" under ")
                .name("[git]")
                .text(" in ")
                .name("config.toml")
                .text("."),
        }
    }

    /// origin turned `command` away at sign-in, and nothing could ask the person.
    fn sign_in_refused(command: &str, refused: &SignInRefused) -> Self {
        Self {
            sentence: crate::prose::Prose::new()
                .text("origin did not let ")
                .name(command)
                .text(format!(" sign in. {}", refused.refusal.meaning())),
        }
    }
}

impl std::fmt::Display for KnownCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence.plain())
    }
}

impl std::error::Error for KnownCause {}

/// How many layers of an error's chain a status shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layers {
    /// The outer sentence alone, as `{error}` prints it.
    Outer,
    /// Every layer, as `{error:#}` prints it.
    Chain,
}

/// Whether a command's output is cut for a status or kept whole for a record.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wording {
    Cut,
    Whole,
}

/// The words of `error` for a status: dux's own sentence for a [`KnownCause`] or
/// an [`IndexLocked`] refusal, else `layers` of the chain joined as `{error:#}`
/// joins them, with each command's output tidied and, for [`Wording::Cut`], cut
/// once; `redact` runs on every word before anything is cut. Ends in one full stop.
fn failure_words(
    error: &anyhow::Error,
    layers: Layers,
    wording: Wording,
    redact: &dyn Fn(&str) -> String,
) -> crate::prose::Prose {
    use crate::command_output::{CommandFailed, for_status, tidy};
    if let Some(known) = error.downcast_ref::<KnownCause>() {
        return crate::command_output::redact_words(known.sentence(), redact);
    }
    if let Some(locked) = error.downcast_ref::<IndexLocked>() {
        return crate::command_output::redact_words(&locked.sentence(), redact);
    }
    let count = match layers {
        Layers::Outer => 1,
        Layers::Chain => usize::MAX,
    };
    let mut words = crate::prose::Prose::new();
    for layer in error.chain().take(count) {
        if !words.is_empty() {
            words.push_text(": ");
        }
        let said = if let Some(failed) = layer.downcast_ref::<CommandFailed>() {
            match wording {
                Wording::Cut => failed.status(redact),
                Wording::Whole => failed.uncut(redact),
            }
        } else if let Some(segments) = layer
            .downcast_ref::<crate::answer::Refused>()
            .and_then(|refused| refused.segments.clone())
        {
            crate::command_output::redact_words(
                &crate::prose::Prose::from_segments(segments),
                redact,
            )
        } else {
            let text = redact(&layer.to_string());
            crate::prose::Prose::from(match wording {
                Wording::Cut => {
                    let shown = for_status(&text);
                    // A command's output inside the text was cut, and logged,
                    // when the text was formatted.
                    if shown.ends_with(crate::command_output::CUT_NOTE)
                        && !text.contains(crate::command_output::CUT_NOTE)
                    {
                        logger::warn(&format!("a status cut what an error said: {text}"));
                    }
                    shown
                }
                Wording::Whole => tidy(&text),
            })
        };
        let was_cut = said.plain().ends_with(crate::command_output::CUT_NOTE);
        words = words.then(said);
        // Whatever follows a cut is in dux.log with the rest, so a status
        // carries one cut note at most.
        if was_cut {
            break;
        }
    }
    crate::command_output::closed(words)
}

/// `error`'s words as a status shows them, cut, with the whole of them kept
/// for the record of the same failure.
fn failure_text(
    error: &anyhow::Error,
    layers: Layers,
    lead: Option<&crate::prose::Prose>,
) -> crate::status_text::StatusText {
    let same = |text: &str| text.to_string();
    let with_lead = |words: crate::prose::Prose| match lead {
        Some(lead) => lead.clone().text(": ").then(words),
        None => words,
    };
    crate::status_text::StatusText::from(with_lead(failure_words(
        error,
        layers,
        Wording::Cut,
        &same,
    )))
    .with_uncut(with_lead(crate::command_output::with_whole_output(|| {
        failure_words(error, layers, Wording::Whole, &same)
    })))
}

/// Why a git action failed, for a status, from the error's outer sentence
/// alone: dux's own sentence for a [`KnownCause`] or an [`IndexLocked`]
/// refusal, else what the error says with a command's output tidied and cut.
/// Ends in one full stop.
pub fn failure_reason(error: &anyhow::Error) -> crate::status_text::StatusText {
    failure_text(error, Layers::Outer, None)
}

/// [`failure_reason`] from every layer of the error's chain.
pub fn failure_reason_chain(error: &anyhow::Error) -> crate::status_text::StatusText {
    failure_text(error, Layers::Chain, None)
}

/// [`failure_reason_chain`] for an answer that must not show `worktree`'s path:
/// the path is redacted from every word before anything is cut.
pub fn failure_reason_redacted(
    error: &anyhow::Error,
    worktree: &Path,
    canonical: Option<&Path>,
) -> crate::prose::Prose {
    failure_words(error, Layers::Chain, Wording::Cut, &|text| {
        redact_resolved_worktree_path(text, worktree, canonical)
    })
}

/// What `{error}` prints, as a status carries it when `worktree`'s path must
/// not show: the path is redacted from the whole words, whatever wraps a
/// command's output, and only then are they cut. The whole words are for the
/// caller's log line.
pub fn redacted_error_text(
    error: &anyhow::Error,
    worktree: &Path,
    canonical: Option<&Path>,
) -> String {
    let whole = crate::command_output::with_whole_output(|| error.to_string());
    redacted_status_words(&whole, worktree, canonical)
}

/// `whole`, a failure's words written whole, as a status carries them when
/// `worktree`'s path must not show: the path goes first, then the cut.
pub fn redacted_status_words(whole: &str, worktree: &Path, canonical: Option<&Path>) -> String {
    crate::command_output::for_status(&redact_resolved_worktree_path(whole, worktree, canonical))
}

/// The status for a git action that failed: `lead` saying which, then
/// [`failure_reason_chain`].
pub fn failure_status(
    lead: impl Into<crate::prose::Prose>,
    error: &anyhow::Error,
) -> crate::status_text::StatusText {
    failure_text(error, Layers::Chain, Some(&lead.into()))
}

/// `stderr` of a failed git command, whole and [`crate::command_output::tidy`]-ed,
/// for a reason kept as text.
fn stderr_said(stderr: &[u8]) -> String {
    crate::command_output::tidy(&String::from_utf8_lossy(stderr))
}

/// The error for a git command that failed in `place`: `lead` says which, and
/// all of `stderr` travels with it.
fn git_failed(lead: impl Into<crate::prose::Prose>, place: &Path, stderr: &[u8]) -> anyhow::Error {
    crate::command_output::CommandFailed::new(lead, place, &String::from_utf8_lossy(stderr)).into()
}

/// [`git_failure`] for a command that talked to origin, or a [`KnownCause`] when
/// origin turned it away at sign-in.
fn network_failure(what: &str, repo: &Path, output: &std::process::Output) -> anyhow::Error {
    let error = git_failure(what, repo, output);
    match SignInRefused::read(&String::from_utf8_lossy(&output.stderr)) {
        Some(refused) => KnownCause::sign_in_refused(what, &refused).into(),
        None => error,
    }
}

/// Build the error for a failed git subprocess from BOTH streams: a hook's
/// stdout is redirected to git's stderr, but git's own "nothing to commit" and
/// "no changes added to commit" arrive on STDOUT with stderr empty (measured on
/// git 2.55), and the unmerged case splits across both. The error carries both
/// whole, with the worktree's path redacted.
fn git_failure(what: &str, worktree_path: &Path, output: &std::process::Output) -> anyhow::Error {
    let mut detail = String::new();
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if !detail.is_empty() {
            detail.push('\n');
        }
        detail.push_str(text);
    }
    if detail.is_empty() {
        detail.push_str("no output");
    }
    let detail = redact_resolved_worktree_path(
        &detail,
        worktree_path,
        fs::canonicalize(worktree_path).ok().as_deref(),
    );
    crate::command_output::CommandFailed::new(format!("{what} failed"), worktree_path, &detail)
        .into()
}

/// Commits the staged changes with `message`, returning git's report.
///
/// # Errors
///
/// Fails when git cannot be run or the commit fails, with git's own reason.
pub fn commit(worktree_path: &Path, message: &str) -> Result<String> {
    let wt = worktree_path.to_string_lossy();
    let lock = IndexLockWait::before_change(worktree_path);
    let output = git_without_auto_maintenance()
        .args(["-C", wt.as_ref(), "commit", "-m", message])
        .output()?;
    if !output.status.success() {
        return Err(lock.explain(
            git_failure("git commit", worktree_path, &output),
            &output,
            Some(worktree_path),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Pushes the checked-out branch to `origin`, setting it as the upstream, and
/// returns git's report; `timeout` bounds the network call.
///
/// # Errors
///
/// Fails when HEAD is detached, git cannot be run, the push fails, or it does not
/// finish within `timeout` (`[git] network_timeout_seconds`; `None` is no limit).
pub fn push(
    worktree_path: &Path,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
) -> Result<String> {
    push_in(worktree_path, timeout, started_by, &[])
}

/// Whose say a push or a pull of the current branch follows about where on
/// origin it goes and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteRule {
    /// dux's: the branch is pushed to and pulled from `origin/<branch>`, and a
    /// push sets that as its upstream. A branch dux manages.
    Dux,
    /// The person's: a push and a pull refuse, before git moves anything, when
    /// the branch's configuration names anything but `origin/<branch>`, a pull
    /// refuses when it names nothing, and a push writes no configuration. The
    /// branch of a worktree the person made.
    Persons,
}

/// [`push`] under `rule`.
///
/// # Errors
///
/// As [`push`], and under [`RemoteRule::Persons`] when the branch's
/// configuration sends its pushes anywhere but `origin/<branch>` or cannot be
/// read.
pub fn push_with(
    worktree_path: &Path,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
    rule: RemoteRule,
) -> Result<String> {
    push_under(worktree_path, timeout, started_by, rule, &[])
}

/// [`push`] with `env` set on git first.
fn push_in(
    worktree_path: &Path,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
    env: &[(&str, &str)],
) -> Result<String> {
    push_under(worktree_path, timeout, started_by, RemoteRule::Dux, env)
}

/// [`push_with`] with `env` set on git first.
fn push_under(
    worktree_path: &Path,
    timeout: Option<std::time::Duration>,
    started_by: StartedBy,
    rule: RemoteRule,
    env: &[(&str, &str)],
) -> Result<String> {
    let Some(branch) = current_branch_opt(worktree_path)? else {
        return Err(anyhow!(
            "HEAD is detached; check out a branch before pushing"
        ));
    };
    let set_upstream = match rule {
        RemoteRule::Dux => true,
        RemoteRule::Persons => {
            let remotes = BranchRemotes::read(worktree_path, &branch)?;
            if let Some(elsewhere) = remotes.push_elsewhere(&branch) {
                return Err(
                    KnownCause::foreign_remote(&branch, &elsewhere, RemoteMove::Push).into(),
                );
            }
            false
        }
    };
    // `--` so the branch is a REFSPEC and never an option: without it a HEAD at a
    // ref named `--all` pushes every branch (measured on git 2.55). Fully qualified,
    // because a refspec's leading `+` means force and a branch may be called `+feature`.
    let refspec = format!("refs/heads/{branch}");
    let mut args = vec!["push"];
    if set_upstream {
        args.push("-u");
    }
    args.extend(["origin", "--", &refspec]);
    let output = network_git_in(worktree_path, &args, "git push", timeout, started_by, env)?;
    if !output.status.success() {
        return Err(network_failure("git push", worktree_path, &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Whether a refusal under [`RemoteRule::Persons`] is about a push or a pull.
#[derive(Clone, Copy, Debug)]
enum RemoteMove {
    Push,
    Pull,
}

/// Where the person's configuration sends a branch other than
/// `origin/<branch>`, spelled as a person reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Elsewhere {
    /// The branch's upstream: `remote/branch`, or a local branch's name.
    Tracks(String),
    /// The remote its pushes go to (`branch.<name>.pushRemote`,
    /// `remote.pushDefault`, or `branch.<name>.remote` with no upstream).
    PushesTo(String),
    /// The ref on origin its pushes go to (`remote.origin.push`).
    PushesAs(String),
}

/// What a branch's configuration says about where it comes from and goes to,
/// read with one `for-each-ref`: git resolves `branch.<name>.pushRemote`,
/// `remote.pushDefault` and `remote.<name>.push` itself.
#[derive(Debug, Default)]
struct BranchRemotes {
    /// The upstream's remote (`.` for a local branch), empty with none.
    upstream_remote: String,
    /// The upstream's ref on that remote, empty with none.
    upstream_ref: String,
    /// The remote pushes go to when the configuration names one, else empty.
    push_remote: String,
    /// The ref on that remote a push updates when a push refspec maps it, else
    /// empty.
    push_ref: String,
}

impl BranchRemotes {
    /// Read `branch`'s configuration in `worktree_path`.
    ///
    /// # Errors
    ///
    /// Fails when git cannot be run or does not answer.
    fn read(worktree_path: &Path, branch: &str) -> Result<Self> {
        let wanted = format!("refs/heads/{branch}");
        let listed = run_git_capture(
            worktree_path,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(upstream:remotename)%00%(upstream:remoteref)%00\
                 %(push:remotename)%00%(push:remoteref)",
                "--",
                &wanted,
            ],
            "read where the branch is pushed and pulled",
        )?;
        // The pattern also matches refs below `wanted/`, so the branch's own line
        // is picked by its full name.
        Ok(listed
            .lines()
            .find_map(|line| {
                let mut fields = line.split('\0');
                (fields.next() == Some(wanted.as_str())).then(|| {
                    let mut next = || fields.next().unwrap_or_default().to_string();
                    Self {
                        upstream_remote: next(),
                        upstream_ref: next(),
                        push_remote: next(),
                        push_ref: next(),
                    }
                })
            })
            .unwrap_or_default())
    }

    /// What the branch tracks when that is anything but `origin/<branch>`;
    /// `Ok(None)` for `origin/<branch>`, `Err(())` when it tracks nothing.
    fn tracks_elsewhere(&self, branch: &str) -> std::result::Result<Option<Elsewhere>, ()> {
        if self.upstream_remote.is_empty() && self.upstream_ref.is_empty() {
            return Err(());
        }
        if self.upstream_remote == "origin" && self.upstream_ref == format!("refs/heads/{branch}") {
            return Ok(None);
        }
        let short = self
            .upstream_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(&self.upstream_ref);
        Ok(Some(Elsewhere::Tracks(if self.upstream_remote == "." {
            short.to_string()
        } else {
            format!("{}/{short}", self.upstream_remote)
        })))
    }

    /// Where the configuration sends a push of the branch when that is
    /// anything but `origin/<branch>`.
    fn push_elsewhere(&self, branch: &str) -> Option<Elsewhere> {
        if let Ok(Some(tracked)) = self.tracks_elsewhere(branch) {
            return Some(tracked);
        }
        if !self.push_remote.is_empty() && self.push_remote != "origin" {
            return Some(Elsewhere::PushesTo(self.push_remote.clone()));
        }
        if !self.push_ref.is_empty() && self.push_ref != format!("refs/heads/{branch}") {
            return Some(Elsewhere::PushesAs(self.push_ref.clone()));
        }
        None
    }
}

/// The contents of a file as raw bytes at HEAD, or `None` for a new file; the
/// plumbing `cat-file` is immune to user configuration.
///
/// # Errors
///
/// Fails when git cannot be run; a path absent at HEAD is `Ok(None)`.
pub fn file_bytes_at_head(worktree_path: &Path, path: &str) -> Result<Option<Vec<u8>>> {
    let output = git_program()
        .args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "cat-file",
            "-p",
            &format!("HEAD:{path}"),
        ])
        .output()?;
    if !output.status.success() {
        // File doesn't exist at HEAD (new/untracked file).
        return Ok(None);
    }
    Ok(Some(output.stdout))
}

/// How long asking git for a committed file's size may take: it reads only the
/// object header, so a wedged filesystem or lock is what the bound is for.
const BLOB_SIZE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The size in bytes of a file's blob at HEAD via `cat-file -s`, which reads the
/// object header without inflating it, or `None` for a new file.
///
/// # Errors
///
/// Fails when git cannot be run, does not answer within [`BLOB_SIZE_TIMEOUT`],
/// or `cat-file -s` prints something other than a decimal size; a path absent
/// at HEAD is `Ok(None)`.
pub fn blob_size_at_head(worktree_path: &Path, path: &str) -> Result<Option<u64>> {
    blob_size_at_head_within(worktree_path, path, BLOB_SIZE_TIMEOUT)
}

fn blob_size_at_head_within(
    worktree_path: &Path,
    path: &str,
    timeout: std::time::Duration,
) -> Result<Option<u64>> {
    let mut command = git_program();
    command.args([
        "-C",
        worktree_path.to_string_lossy().as_ref(),
        "cat-file",
        "-s",
        &format!("HEAD:{path}"),
    ]);
    let output = match crate::bounded_command::run_command_with_timeout(
        command,
        crate::bounded_command::ChildGroup::New,
        timeout,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        "git",
    ) {
        crate::bounded_command::CommandOutcome::Completed(output) => output,
        crate::bounded_command::CommandOutcome::TimedOut => {
            return Err(anyhow!(
                "git cat-file did not answer for {path} within {}s",
                crate::duration_text::whole_seconds(timeout)
            ));
        }
        crate::bounded_command::CommandOutcome::Failed(err)
        | crate::bounded_command::CommandOutcome::NotFound(err) => {
            return Err(anyhow!("failed to run git cat-file for {path}: {err}"));
        }
    };
    if !output.status.success() {
        // Not present at HEAD (new/untracked file).
        return Ok(None);
    }
    // A successful `cat-file -s` prints only a decimal size, so a parse failure is
    // genuinely unexpected output and must not collapse into the "absent" sentinel.
    let raw = String::from_utf8_lossy(&output.stdout);
    let size = raw.trim().parse::<u64>().map_err(|e| {
        anyhow!(
            "git cat-file -s returned non-numeric output {:?}: {e}",
            raw.trim()
        )
    })?;
    Ok(Some(size))
}

/// At most `limit` bytes of a file's blob at HEAD, or `None` when the path is absent:
/// streams `cat-file -p` and stops at the limit, so a huge blob costs little memory.
pub(crate) fn file_prefix_at_head(
    worktree_path: &Path,
    path: &str,
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    // Presence is answered by the object header, not the streaming read's exit status:
    // closing the pipe early kills git with SIGPIPE, which would read as "absent".
    if blob_size_at_head(worktree_path, path)?.is_none() {
        return Ok(None);
    }
    // A listing child, so a git that does not answer is stopped at its deadline.
    let output = listing_child::output_prefix(
        git_program().args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "cat-file",
            "-p",
            &format!("HEAD:{path}"),
        ]),
        crate::numeric::usize_to_u64(limit),
        "git cat-file",
    )
    .map_err(|err| {
        if err.kind() == std::io::ErrorKind::TimedOut {
            anyhow!("git cat-file did not answer for {path}: {err}")
        } else {
            anyhow!("failed to run git cat-file for {path}: {err}")
        }
    })?;
    Ok(Some(output.stdout))
}

/// Whether `candidate` lies inside `base`, both canonicalized; `false` when either cannot be.
pub fn is_under(base: &Path, candidate: &Path) -> bool {
    match (base.canonicalize(), candidate.canonicalize()) {
        (Ok(b), Ok(c)) => c.starts_with(b),
        _ => false,
    }
}

/// The single security boundary for client-supplied worktree-relative paths:
/// resolves `rel_path` under `worktree`, rejecting empty or absolute paths, any
/// `..`/`.`/root/prefix component, the `.git` directory, and — for a path that
/// exists — a symlink whose realpath escapes the worktree.
///
/// A literal `.` is refused even though it is lexically harmless: after a symlink
/// POSIX resolves `.` against the link's target, and `Path::parent()` strips the
/// symlink, so a containment check could run against the worktree root instead of
/// the link's real location. A DANGLING symlink is checked on its own branch,
/// because `exists()` follows it and would skip the containment checks.
///
/// Used by every surface that reads or writes a file from a client path, so the
/// escape check lives in one tested place.
///
/// # Errors
///
/// Fails when the path is malformed, escapes the worktree, or reaches into the git directory.
pub fn resolve_worktree_path(worktree: &Path, rel_path: &str) -> anyhow::Result<PathBuf> {
    use crate::worktree_file::WorktreePathError;
    let rp = Path::new(rel_path);
    if rp.as_os_str().is_empty()
        || rp.is_absolute()
        || rp.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
        // `Path::components()` normalizes a non-leading `.` away, so check the raw
        // string instead, catching every `.` segment anywhere in the path.
        || rel_path.split('/').any(|seg| seg == ".")
    {
        return Err(anyhow::Error::new(WorktreePathError::Invalid {
            path: rel_path.to_string(),
        }));
    }
    // Never touch a git metadata directory: `.git` is rejected as ANY component,
    // because a nested repo's `.git` must be unreachable too; case-insensitively.
    if has_git_component(rp) {
        return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
            path: rel_path.to_string(),
        }));
    }
    let joined = worktree.join(rel_path);
    let real_worktree = std::fs::canonicalize(worktree)
        .with_context(|| format!("cannot canonicalize worktree for {rel_path}"))?;
    match walk_worktree_path(&real_worktree, rel_path) {
        WalkOutcome::EscapesWorktree => {
            return Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
                path: rel_path.to_string(),
            }));
        }
        WalkOutcome::GitDirectory => {
            return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
                path: rel_path.to_string(),
            }));
        }
        WalkOutcome::StaysInside => {}
    }
    match std::fs::canonicalize(&joined) {
        Ok(real) => {
            check_canonical_under_worktree(worktree, &real, rel_path)?;
        }
        Err(err) => match std::fs::symlink_metadata(&joined) {
            // An unfollowable leaf symlink (dangling, looping, or pointing into an
            // unreadable in-worktree folder) still resolves at the link itself.
            Ok(meta) if meta.file_type().is_symlink() => {}
            // Neither a target nor a link exists yet; create callers check parent containment.
            Err(sym_err)
                if err.kind() == std::io::ErrorKind::NotFound
                    && sym_err.kind() == std::io::ErrorKind::NotFound => {}
            _ => {
                return Err(
                    anyhow::Error::new(err).context(format!("cannot resolve path {rel_path}"))
                );
            }
        },
    }
    Ok(joined)
}

/// Checks that `real_candidate` stays inside `worktree` and outside `.git`,
/// propagating any disk error from canonicalizing `worktree`.
fn check_canonical_under_worktree(
    worktree: &Path,
    real_candidate: &Path,
    rel_path: &str,
) -> anyhow::Result<()> {
    use crate::worktree_file::WorktreePathError;
    let real_worktree = std::fs::canonicalize(worktree)
        .with_context(|| format!("cannot canonicalize worktree for {rel_path}"))?;
    let Ok(rel) = real_candidate.strip_prefix(&real_worktree) else {
        return Err(anyhow::Error::new(WorktreePathError::EscapesWorktree {
            path: rel_path.to_string(),
        }));
    };
    if has_git_component(rel) {
        return Err(anyhow::Error::new(WorktreePathError::GitDirectory {
            path: rel_path.to_string(),
        }));
    }
    Ok(())
}

/// Where a worktree-relative path leads when `canonicalize` could not resolve it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkOutcome {
    StaysInside,
    EscapesWorktree,
    GitDirectory,
}

enum WalkStep {
    Root,
    Parent,
    Normal(std::ffi::OsString),
    EndLink { must_be_inside: bool },
}

fn push_path_steps_front(path: &Path, queue: &mut std::collections::VecDeque<WalkStep>) {
    let steps: Vec<WalkStep> = path
        .components()
        .filter_map(|c| match c {
            Component::RootDir => Some(WalkStep::Root),
            Component::ParentDir => Some(WalkStep::Parent),
            Component::Normal(name) => Some(WalkStep::Normal(name.to_os_string())),
            Component::CurDir | Component::Prefix(_) => None,
        })
        .collect();
    for step in steps.into_iter().rev() {
        queue.push_front(step);
    }
}

fn classify_path(real_worktree: &Path, candidate: &Path) -> WalkOutcome {
    let Ok(rel) = candidate.strip_prefix(real_worktree) else {
        return WalkOutcome::EscapesWorktree;
    };
    if has_git_component(rel) {
        return WalkOutcome::GitDirectory;
    }
    WalkOutcome::StaysInside
}

fn normalize_remaining(base: &Path, steps: impl IntoIterator<Item = WalkStep>) -> PathBuf {
    let mut out = base.to_path_buf();
    for step in steps {
        match step {
            WalkStep::Root => out = PathBuf::from("/"),
            WalkStep::Parent => {
                out.pop();
            }
            WalkStep::Normal(name) => out.push(name),
            WalkStep::EndLink { .. } => {}
        }
    }
    out
}

struct WorktreeWalk<'a> {
    real_worktree: &'a Path,
    cur: PathBuf,
    queue: std::collections::VecDeque<WalkStep>,
    active_links: Vec<PathBuf>,
    hops: usize,
    saw_git: bool,
}

impl<'a> WorktreeWalk<'a> {
    fn new(real_worktree: &'a Path, rel_path: &str) -> Self {
        let mut queue = std::collections::VecDeque::new();
        push_path_steps_front(Path::new(rel_path), &mut queue);
        Self {
            real_worktree,
            cur: real_worktree.to_path_buf(),
            queue,
            active_links: Vec::new(),
            hops: 0,
            saw_git: false,
        }
    }

    fn finish_with_git(&self, outcome: WalkOutcome) -> WalkOutcome {
        if outcome == WalkOutcome::StaysInside && self.saw_git {
            WalkOutcome::GitDirectory
        } else {
            outcome
        }
    }

    fn stopped(&mut self, name: std::ffi::OsString) -> WalkOutcome {
        // Once the walk has left the worktree and hit an unreadable or missing step,
        // never let unverified `..` segments claim to return.
        if !self.cur.starts_with(self.real_worktree) {
            return WalkOutcome::EscapesWorktree;
        }
        let rest = std::mem::take(&mut self.queue);
        let dest = normalize_remaining(
            &self.cur,
            std::iter::once(WalkStep::Normal(name)).chain(rest),
        );
        self.finish_with_git(classify_path(self.real_worktree, &dest))
    }

    fn step_symlink(&mut self, name: std::ffi::OsString, next: PathBuf) -> Option<WalkOutcome> {
        const MAX_SYMLINK_HOPS: usize = 40;
        if let Some(cycle_start) = self.active_links.iter().position(|p| p == &next) {
            let cycle = &self.active_links[cycle_start..];
            if cycle.iter().any(|p| !p.starts_with(self.real_worktree)) {
                return Some(WalkOutcome::EscapesWorktree);
            }
            if self.saw_git
                || cycle.iter().any(|p| {
                    p.strip_prefix(self.real_worktree)
                        .is_ok_and(has_git_component)
                })
            {
                return Some(WalkOutcome::GitDirectory);
            }
            return Some(WalkOutcome::StaysInside);
        }
        if self.hops >= MAX_SYMLINK_HOPS {
            if self
                .active_links
                .iter()
                .any(|p| !p.starts_with(self.real_worktree))
                || !next.starts_with(self.real_worktree)
            {
                return Some(WalkOutcome::EscapesWorktree);
            }
            let rest = std::mem::take(&mut self.queue);
            let dest = normalize_remaining(
                &self.cur,
                std::iter::once(WalkStep::Normal(name)).chain(rest),
            );
            return Some(self.finish_with_git(classify_path(self.real_worktree, &dest)));
        }
        let must_be_inside = next.starts_with(self.real_worktree);
        match std::fs::read_link(&next) {
            Ok(target) => {
                self.hops += 1;
                self.active_links.push(next);
                self.queue.push_front(WalkStep::EndLink { must_be_inside });
                push_path_steps_front(&target, &mut self.queue);
                None
            }
            Err(_) => Some(self.stopped(name)),
        }
    }

    fn run(mut self) -> WalkOutcome {
        while let Some(step) = self.queue.pop_front() {
            match step {
                WalkStep::EndLink { must_be_inside } => {
                    self.active_links.pop();
                    if must_be_inside {
                        if !self.cur.starts_with(self.real_worktree) {
                            return WalkOutcome::EscapesWorktree;
                        }
                        if self
                            .cur
                            .strip_prefix(self.real_worktree)
                            .is_ok_and(has_git_component)
                        {
                            self.saw_git = true;
                        }
                    } else if !self.real_worktree.starts_with(&self.cur) {
                        // An external symlink is allowed only when it resolves an ancestor
                        // prefix of the worktree (such as `/var` -> `/private/var`) or the
                        // worktree itself.
                        return WalkOutcome::EscapesWorktree;
                    }
                }
                WalkStep::Root => self.cur = PathBuf::from("/"),
                WalkStep::Parent => {
                    self.cur.pop();
                    if self.active_links.is_empty() && !self.cur.starts_with(self.real_worktree) {
                        return WalkOutcome::EscapesWorktree;
                    }
                }
                WalkStep::Normal(name) => {
                    let next = self.cur.join(&name);
                    if next
                        .strip_prefix(self.real_worktree)
                        .is_ok_and(has_git_component)
                    {
                        self.saw_git = true;
                    }
                    match std::fs::symlink_metadata(&next) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            if let Some(outcome) = self.step_symlink(name, next) {
                                return outcome;
                            }
                        }
                        Ok(_) => {
                            if !next.starts_with(self.real_worktree)
                                && !self.real_worktree.starts_with(&next)
                            {
                                return WalkOutcome::EscapesWorktree;
                            }
                            self.cur = next;
                        }
                        Err(_) => return self.stopped(name),
                    }
                }
            }
        }
        self.finish_with_git(classify_path(self.real_worktree, &self.cur))
    }
}

/// Walk `rel_path` from `real_worktree`, expanding symlinks manually so dangling,
/// looping, escaping, or unreadable paths are classified as inside, `.git`, or escaping.
pub(crate) fn walk_worktree_path(real_worktree: &Path, rel_path: &str) -> WalkOutcome {
    WorktreeWalk::new(real_worktree, rel_path).run()
}

/// Whether `path` has a `.git` component, ignoring case.
pub(crate) fn has_git_component(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
    })
}

/// Shorten `path` for display by stripping a leading `base` directory, boundary-safe
/// so `/home/pat` does not strip `/home/patrick/x`; `path` unchanged when `base` is
/// `None`, empty, not its prefix, or `path` itself.
pub fn display_path_relative_to(path: &str, base: Option<&str>) -> String {
    let Some(base) = base else {
        return path.to_string();
    };
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix(base)
        && let Some(sub) = rest.strip_prefix('/')
    {
        let sub = sub.trim_start_matches('/');
        if !sub.is_empty() {
            return sub.to_string();
        }
    }
    path.to_string()
}

/// Upper bound on one `git branch -m`: normally instantaneous, and a multi-second
/// wait means the process is wedged, which would otherwise leave the rename
/// worker's in-flight marker set for the process's lifetime.
const RENAME_BRANCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Wait for `child` to exit, killing it and returning an error when `timeout` first
/// elapses; polls `try_wait` so a wedged process cannot hang the caller, and reaps
/// the child before returning so no zombie is left. `what` names it in the error.
fn wait_child_or_kill(
    child: &mut std::process::Child,
    timeout: std::time::Duration,
    what: &str,
) -> Result<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!(
                "{what} timed out after {}s and was terminated",
                crate::duration_text::whole_seconds(timeout)
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Rename a git branch inside a worktree with `git branch -m`, bounded by
/// [`RENAME_BRANCH_TIMEOUT`] so a wedged git cannot strand the rename worker.
///
/// # Errors
///
/// Fails when git cannot be started, does not finish within [`RENAME_BRANCH_TIMEOUT`], or `git
/// branch -m` fails.
pub fn rename_branch(worktree_path: &Path, old_name: &str, new_name: &str) -> Result<()> {
    let mut child = git_program()
        .args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "branch",
            "-m",
            // `--` so the two names are REFS and never options (measured on git 2.55:
            // `git branch -m --force renamed` obeys the flag, renames the current
            // branch forcibly, leaves the requested one untouched and exits 0).
            "--",
            old_name,
            new_name,
        ])
        .stdout(Stdio::null())
        // `git branch -m` writes only a short line to stderr on failure, so leaving it
        // undrained until the child exits cannot deadlock; read it after the wait.
        .stderr(Stdio::piped())
        .spawn()?;
    let status = wait_child_or_kill(&mut child, RENAME_BRANCH_TIMEOUT, "git branch rename")?;
    if !status.success() {
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            use std::io::Read;
            let _ = pipe.read_to_string(&mut stderr);
        }
        return Err(crate::command_output::CommandFailed::new(
            "git branch rename failed",
            worktree_path,
            &stderr,
        )
        .into());
    }
    Ok(())
}

/// The display name a STANDALONE agent gets: the typed name when the user gave
/// one, otherwise the folder's own name as a valid agent name.
///
/// The result is never empty, because every row label falls back through the
/// branch name and a standalone agent has none. A typed name comes back trimmed
/// and unchecked: refusing it is the create's job ([`invalid_agent_name_refusal`]).
pub fn standalone_agent_title(typed: &str, folder: &Path) -> String {
    let typed = typed.trim();
    if !typed.is_empty() {
        return typed.to_string();
    }
    standalone_agent_name_from_folder(folder)
}

/// A folder's own name converted into a valid agent name, for a standalone agent
/// nobody named: every run of characters a name cannot hold becomes one `-`, and
/// separators are trimmed, falling back to a fixed name when nothing is left.
///
/// The web's `standaloneAgentDefaultName` is its twin, pinned by shared vectors,
/// because the create dialog promises this name.
pub(crate) fn standalone_agent_name_from_folder(folder: &Path) -> String {
    let raw = folder
        .file_name()
        .map_or_default(|name| name.to_string_lossy().to_string());
    let mut out = String::new();
    // Inside a run of characters a name cannot hold, so a literal dash beside
    // it joins that run's one separator instead of doubling it.
    let mut in_separator = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            in_separator = false;
        } else if ch == '-' {
            if !in_separator {
                out.push('-');
            }
        } else {
            if !out.ends_with('-') {
                out.push('-');
            }
            in_separator = true;
        }
    }
    let trimmed = out.trim_matches(|c: char| c == '-' || c == '_');
    if trimmed.is_empty() {
        return "standalone-agent".to_string();
    }
    trimmed.to_string()
}

/// What an agent name may be, said the same way in every refusal of one.
pub(crate) const AGENT_NAME_RULE: &str = "An agent name must be a name git accepts as a branch, so \
     no spaces, none of ~ ^ : ? * [ \\, no \"..\", and it cannot start with \"-\" or end \
     with \"/\", \".\" or \".lock\".";

/// The sentence a create refuses an invalid agent name with, the same for a
/// managed agent and a standalone one.
pub fn invalid_agent_name_refusal(name: &str) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("Invalid agent name ")
        .name(name)
        .text(format!(". {AGENT_NAME_RULE}"))
}

/// A random two-word name joined by a dash, as a new agent's default name.
///
/// # Panics
///
/// Never in practice: the built-in word lists are not empty, which is the only way generating a
/// name can fail.
pub fn docker_style_name() -> String {
    petname::petname(2, "-").expect("petname generation should not fail")
}

/// Whether git accepts `name` as a branch name, by `git check-ref-format --branch`
/// without running git, because every keystroke in a name field asks.
///
/// An agent's name becomes its branch, which is what lets a pull request's head
/// branch name its agent. The web's `isValidAgentName` is its twin, pinned by
/// shared vectors. `@` and any bidirectional control are refused on purpose.
#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "git refuses a ref component ending in exactly .lock, a case-sensitive rule"
)]
pub fn is_valid_agent_name(name: &str) -> bool {
    // The branch form's own refusals, on top of the ref name rules below.
    if name.is_empty() || name.starts_with('-') || name == "HEAD" || name == "@" {
        return false;
    }
    if name.chars().any(never_in_an_agent_name) {
        return false;
    }
    if name.contains("..") || name.contains("@{") || name.ends_with('.') {
        return false;
    }
    // An empty component is a leading or trailing slash, or `//`.
    name.split('/').all(|component| {
        !component.is_empty() && !component.starts_with('.') && !component.ends_with(".lock")
    })
}

/// A character no agent name may hold anywhere: what git refuses anywhere in
/// a ref name (ASCII control characters and DEL, space, and `~ ^ : ? * [ \`),
/// and the bidirectional controls.
fn never_in_an_agent_name(ch: char) -> bool {
    ch.is_ascii_control()
        || matches!(ch, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        || crate::bidi::is_bidi_control(ch)
}

/// The folder a NEW agent's worktree is named from its name: every character other
/// than a letter, digit (any script), `-` and `_` becomes `-`, so
/// `dependabot/cargo/tray-icon-0.26.1` lands in `dependabot-cargo-tray-icon-0-26-1`.
///
/// A flat folder keeps slashes from nesting agents and other characters out of the
/// path; two names that flatten alike want the same folder and the second create is
/// refused. A non-ASCII name ends in a short hash of the WHOLE raw name, because
/// macOS treats canonically equivalent spellings as one folder, and a name past
/// [`AGENT_FOLDER_MAX_UNITS`] is cut and gets the same hash.
pub(crate) fn agent_folder_name(name: &str) -> String {
    use sha2::{Digest, Sha256};

    let flat: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let units = |text: &str| -> usize {
        text.chars()
            .map(|ch| if ch.is_ascii() { 1 } else { 4 })
            .sum()
    };
    if name.is_ascii() && flat.len() <= AGENT_FOLDER_MAX_UNITS {
        return flat;
    }
    let digest = Sha256::digest(name.as_bytes());
    let hash = crate::text::hex_lower(&digest[..8]);
    let budget = AGENT_FOLDER_MAX_UNITS - hash.len() - 1;
    let mut used = 0;
    let kept: String = flat
        .chars()
        .take_while(|ch| {
            used += units(ch.encode_utf8(&mut [0; 4]));
            used <= budget
        })
        .collect();
    format!("{kept}-{hash}")
}

/// The most a folder name from [`agent_folder_name`] may measure, counting an ASCII
/// character as 1 and any other as 4, which covers Linux's 255 bytes and HFS+.
const AGENT_FOLDER_MAX_UNITS: usize = 200;

/// Input mapper for agent name text fields, for [`TextInput::with_char_map`]: a
/// space becomes a dash and a character no agent name may hold is refused as typed;
/// [`is_valid_agent_name`] judges the whole name on submit.
pub fn agent_name_char_map(_text: &str, _cursor: usize, ch: char) -> Option<char> {
    let ch = if ch == ' ' { '-' } else { ch };
    (!never_in_an_agent_name(ch)).then_some(ch)
}

#[cfg(test)]
pub(crate) mod test_support {
    /// A `git` command that cannot see the developer's own configuration; every
    /// git-shelling fixture in this crate builds its command here.
    ///
    /// A fixture that shells out directly reads whatever the developer configured,
    /// and `url.*.insteadOf` in particular is APPLIED by `git remote get-url`, so a
    /// fixture remote resolves to a host nobody wrote down. Isolation is per
    /// command, through the child's environment, which a threaded test binary needs.
    /// Production keeps the user's configuration, because the rewritten URL is the
    /// one git actually contacts.
    pub(crate) fn git_command() -> std::process::Command {
        let mut command = crate::test_git::fixture_git();
        isolate_git_config(&mut command);
        command
    }

    /// Applies the isolation to an already-built command, so the removals land AFTER
    /// anything that sets the variables, exactly as for one the test process inherited.
    ///
    /// Git reads configuration from FILES and separately from the ENVIRONMENT, and the
    /// environment carries the same hazard: `GIT_CONFIG_COUNT` with a numbered key and
    /// value installs an `url.*.insteadOf`, and `GIT_CONFIG_PARAMETERS` is a second,
    /// independent channel a zero count does not neutralise (both measured).
    pub(crate) fn isolate_git_config(command: &mut std::process::Command) {
        command
            // Refuses `/etc/gitconfig` on every git version.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // The explicit paths (git >= 2.32) also cover `$HOME` and
            // `$XDG_CONFIG_HOME` lookups, which is what makes the global file
            // unreachable rather than merely relocated.
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS");
    }

    fn run(args: &[&std::ffi::OsStr]) {
        let out = git_command().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A bare repository at `dir/remote.git` to clone from, whose default
    /// branch `main` has one commit and which also has a branch `feature`.
    pub(crate) fn bare_remote_with_commit(dir: &std::path::Path) -> std::path::PathBuf {
        let seed = dir.join("seed");
        let remote = dir.join("remote.git");
        run(&[
            "init".as_ref(),
            "-q".as_ref(),
            "-b".as_ref(),
            "main".as_ref(),
            seed.as_os_str(),
        ]);
        let in_seed = |args: &[&str]| {
            let mut all: Vec<&std::ffi::OsStr> = vec!["-C".as_ref(), seed.as_os_str()];
            all.extend(args.iter().map(std::ffi::OsStr::new));
            run(&all);
        };
        in_seed(&["config", "user.name", "test"]);
        in_seed(&["config", "user.email", "t@t"]);
        in_seed(&["commit", "-q", "--allow-empty", "-m", "init"]);
        in_seed(&["branch", "feature"]);
        run(&[
            "clone".as_ref(),
            "-q".as_ref(),
            "--bare".as_ref(),
            seed.as_os_str(),
            remote.as_os_str(),
        ]);
        remote
    }

    /// Adds a committed submodule `sub` to the repository at `repo`, then leaves an
    /// untracked file inside it, so `git status` lists `sub` as modified and the
    /// uncommitted-changes copy has nothing of it to carry.
    pub(crate) fn add_dirty_submodule(repo: &std::path::Path) {
        // Inside `.git`, so the repository's own status never lists it.
        let source = repo.join(".git").join("sub-source");
        run(&[
            "init".as_ref(),
            "-q".as_ref(),
            "-b".as_ref(),
            "main".as_ref(),
            source.as_os_str(),
        ]);
        let in_source = |args: &[&str]| {
            let mut all: Vec<&std::ffi::OsStr> = vec!["-C".as_ref(), source.as_os_str()];
            all.extend(args.iter().map(std::ffi::OsStr::new));
            run(&all);
        };
        in_source(&["config", "user.name", "test"]);
        in_source(&["config", "user.email", "t@t"]);
        in_source(&["commit", "-q", "--allow-empty", "-m", "sub init"]);
        let in_repo = |args: &[&str]| {
            let mut all: Vec<&std::ffi::OsStr> = vec!["-C".as_ref(), repo.as_os_str()];
            all.extend(args.iter().map(std::ffi::OsStr::new));
            run(&all);
        };
        in_repo(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source.to_str().unwrap(),
            "sub",
        ]);
        in_repo(&["commit", "-q", "-m", "add a submodule"]);
        std::fs::write(repo.join("sub").join("scratch.txt"), "untracked\n").unwrap();
    }

    /// Takes `repo`'s index lock the way git does, over and over, and says whether
    /// another process held it at any of the attempts.
    fn index_lock_is_met(repo: &std::path::Path) -> bool {
        let lock = repo.join(".git").join("index.lock");
        (0..2000).any(|_| {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock)
            {
                Ok(_) => {
                    std::fs::remove_file(&lock).unwrap();
                    false
                }
                Err(error) => error.kind() == std::io::ErrorKind::AlreadyExists,
            }
        })
    }

    /// How many of `commits` empty commits a person makes in `repo`, the
    /// repository's top level, git refuses because another process holds its
    /// index lock (each commit is preceded by many bare attempts at the lock), while
    /// `read` runs over and over on another thread. Before each
    /// read the time of the tracked file `touched` moves and its content does
    /// not, the case where a git command that refreshes the index writes it
    /// back. Panics when a commit fails for any other reason, when the first read
    /// does not complete within a minute, or when no read ran while the commits
    /// did.
    pub(crate) fn commits_refused_while_reading(
        repo: &std::path::Path,
        touched: &str,
        commits: usize,
        read: impl Fn() + Send + 'static,
    ) -> usize {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        // Enough tracked files that a read which takes the lock holds it a while.
        let pad = repo.join("pad");
        std::fs::create_dir_all(&pad).unwrap();
        for n in 0..2000 {
            std::fs::write(pad.join(format!("{n}.txt")), format!("{n}\n")).unwrap();
        }
        let git = |args: &[&str]| {
            git_command()
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap()
        };
        assert!(git(&["add", "pad"]).status.success());
        assert!(git(&["commit", "-q", "-m", "pad"]).status.success());
        // Every git command that refreshes the index runs this slow hook, which
        // exits non-zero so git falls back to scanning: a read that takes the lock
        // holds it for the hook's time, a wide window for a commit to land in.
        let hook = repo.join(".git").join("fsmonitor-slow");
        std::fs::write(&hook, "#!/bin/sh\nsleep 0.02\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        assert!(
            git(&["config", "core.fsmonitor", hook.to_str().unwrap()])
                .status
                .success()
        );
        let touched = repo.join(touched);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let reads = std::sync::Arc::new(AtomicUsize::new(0));
        let reader = {
            let (stop, reads) = (std::sync::Arc::clone(&stop), std::sync::Arc::clone(&reads));
            std::thread::spawn(move || {
                let file = std::fs::File::options().write(true).open(&touched).unwrap();
                let mut seconds = 0;
                while !stop.load(Ordering::SeqCst) {
                    // A whole second later each time: a time git records only
                    // to the second must move too.
                    seconds += 1;
                    let moved = std::time::SystemTime::now()
                        + std::time::Duration::from_secs(3600 + seconds);
                    file.set_modified(moved).unwrap();
                    read();
                    reads.fetch_add(1, Ordering::SeqCst);
                }
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while reads.load(Ordering::SeqCst) == 0 {
            let stuck = if reader.is_finished() {
                Some("the reader thread ended before its first read completed")
            } else if std::time::Instant::now() >= deadline {
                Some("no read completed within 60 s")
            } else {
                None
            };
            if let Some(stuck) = stuck {
                stop.store(true, Ordering::SeqCst);
                panic!("{stuck}");
            }
            std::thread::yield_now();
        }
        let before = reads.load(Ordering::SeqCst);
        let mut refused = 0;
        for i in 0..commits {
            // An uneven pause, so the commits do not fall into step with the reads.
            std::thread::sleep(std::time::Duration::from_micros(
                u64::try_from(i * 7919 % 2000).unwrap(),
            ));
            // A commit's own attempt at the lock is a moment wide, and a read holds
            // it for far less than a commit takes: take the lock the way git does,
            // over and over, so a read holding it is met many times per commit.
            let met = index_lock_is_met(repo);
            if met {
                refused += 1;
                continue;
            }
            let message = format!("commit {i}");
            let out = git(&[
                "commit",
                "-q",
                "--allow-empty",
                "--no-verify",
                "-m",
                &message,
            ]);
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(stderr.contains("index.lock"), "the commit failed: {stderr}");
                refused += 1;
            }
        }
        let during = reads.load(Ordering::SeqCst) - before;
        stop.store(true, Ordering::SeqCst);
        reader.join().unwrap();
        assert!(during > 1, "only {during} reads ran while the commits did");
        refused
    }

    /// A bare repository at `dir/empty.git` with no commits at all.
    pub(crate) fn empty_bare_remote(dir: &std::path::Path) -> std::path::PathBuf {
        let remote = dir.join("empty.git");
        run(&[
            "init".as_ref(),
            "-q".as_ref(),
            "--bare".as_ref(),
            "-b".as_ref(),
            "main".as_ref(),
            remote.as_os_str(),
        ]);
        remote
    }

    /// [`bare_remote_with_commit`] whose `HEAD` names a branch that does not
    /// exist, so a clone of it cannot check its default branch out.
    pub(crate) fn bare_remote_with_missing_head(dir: &std::path::Path) -> std::path::PathBuf {
        let remote = bare_remote_with_commit(dir);
        run(&[
            "--git-dir".as_ref(),
            remote.as_os_str(),
            "symbolic-ref".as_ref(),
            "HEAD".as_ref(),
            "refs/heads/missing".as_ref(),
        ]);
        remote
    }
}

/// The GitHub repository a remote names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRemote {
    /// The GitHub host, such as `github.com`.
    pub host: String,
    /// The repository as `owner/repo`.
    pub owner_repo: String,
}

impl GitHubRemote {
    /// Whether a pull request on `host` in `owner_repo` lives in this
    /// repository. Hosts and repository names are compared without case,
    /// as GitHub does.
    pub(crate) fn holds(&self, host: &str, owner_repo: &str) -> bool {
        crate::gh::normalized_github_host(&self.host)
            .eq_ignore_ascii_case(&crate::gh::normalized_github_host(host))
            && self.owner_repo.eq_ignore_ascii_case(owner_repo)
    }
}

/// What reading a worktree's `origin` concluded: THREE outcomes, because a caller
/// that can only see "resolved" and "nothing" cannot tell an address it may not ask
/// about from one it could not read, and they want opposite handling.
///
/// The distinction is load-bearing in the PR poller: an unresolved address may fall
/// back to the host remembered with the last pull request, a denied one may not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteResolution {
    /// git could not read an `origin`, or what it read is not an address dux
    /// can parse into a host and an `owner/repo`.
    Unresolved,
    /// A readable address whose host the policy does not allow: dux knows where this
    /// agent pushes and may not ask about it, so the answer is to ask nothing.
    Denied,
    /// A readable address on a host dux may name when it calls `gh`.
    Allowed(GitHubRemote),
}

impl RemoteResolution {
    /// The allowed remote, for callers whose only question is whether they have
    /// one they may use.
    pub(crate) fn allowed(self) -> Option<GitHubRemote> {
        match self {
            Self::Allowed(remote) => Some(remote),
            Self::Unresolved | Self::Denied => None,
        }
    }
}

/// Returns the GitHub host and `"owner/repo"` parsed from the `origin` remote
/// URL, or `None` if the remote doesn't point to GitHub or the command fails.
pub(crate) fn remote_github_repo(
    worktree_path: &Path,
    policy: &crate::gh::GithubHostPolicy,
) -> Option<GitHubRemote> {
    resolve_remote_github_repo(worktree_path, policy).allowed()
}

/// [`remote_github_repo`] keeping the reason it has no answer. See
/// [`RemoteResolution`].
pub(crate) fn resolve_remote_github_repo(
    worktree_path: &Path,
    policy: &crate::gh::GithubHostPolicy,
) -> RemoteResolution {
    let Ok(output) = git_program()
        .args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "remote",
            "get-url",
            "origin",
        ])
        .output()
    else {
        return RemoteResolution::Unresolved;
    };
    if !output.status.success() {
        return RemoteResolution::Unresolved;
    }
    resolve_remote_from_git_output(&output.stdout, policy)
}

/// What reading a checkout's `origin` came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OriginRead {
    Found(GitHubRemote),
    /// The checkout has no remote named `origin`, which is an ordinary state.
    NoOrigin,
    /// Git could not answer, or the address is not `host/owner/repo`.
    Unreadable(String),
}

/// The host and `owner/repo` a checkout's `origin` names, on any host and
/// whatever the GitHub host policy says. Spawns git, so it runs on a worker.
pub(crate) fn origin_repository(worktree_path: &Path) -> OriginRead {
    let output = match git_program()
        .args([
            "-C",
            worktree_path.to_string_lossy().as_ref(),
            "remote",
            "get-url",
            "origin",
        ])
        .output()
    {
        Ok(output) => output,
        Err(err) => return OriginRead::Unreadable(format!("git could not run: {err}")),
    };
    if !output.status.success() {
        // `git remote get-url` exits 2 for a remote that is not configured.
        if output.status.code() == Some(2) {
            return OriginRead::NoOrigin;
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        return OriginRead::Unreadable(format!(
            "git remote get-url origin failed ({}): {}",
            output.status,
            stderr.trim()
        ));
    }
    let Ok(text) = std::str::from_utf8(&output.stdout) else {
        return OriginRead::Unreadable("the origin address is not valid UTF-8".to_string());
    };
    match parse_remote_address(strip_git_record_terminator(text)) {
        Some(remote) => OriginRead::Found(remote),
        None => OriginRead::Unreadable(
            "the origin address is not a host followed by exactly owner/repo".to_string(),
        ),
    }
}

/// The parse half of [`resolve_remote_github_repo`], keeping the reason.
pub(crate) fn resolve_remote_from_git_output(
    stdout: &[u8],
    policy: &crate::gh::GithubHostPolicy,
) -> RemoteResolution {
    let Ok(text) = std::str::from_utf8(stdout) else {
        return RemoteResolution::Unresolved;
    };
    classify_github_remote(strip_git_record_terminator(text), policy)
}

/// Classify the address grammar first, then apply the host access policy.
pub(crate) fn classify_github_remote(
    url: &str,
    policy: &crate::gh::GithubHostPolicy,
) -> RemoteResolution {
    match parse_remote_address(url) {
        None => RemoteResolution::Unresolved,
        Some(remote) if policy.allows(&remote.host) => RemoteResolution::Allowed(remote),
        Some(_) => RemoteResolution::Denied,
    }
}

/// The parse half of [`remote_github_repo`]: git's raw stdout for `git remote
/// get-url`, minus exactly the one record terminator git put there, never trimmed.
///
/// Invalid UTF-8 is refused rather than lossily substituted, because U+FFFD is
/// neither a control character nor whitespace and would travel into a `gh --repo`
/// argument as part of a name nobody wrote.
#[cfg(test)]
pub(crate) fn github_remote_from_git_output_with(
    stdout: &[u8],
    policy: &crate::gh::GithubHostPolicy,
) -> Option<GitHubRemote> {
    resolve_remote_from_git_output(stdout, policy).allowed()
}

/// [`github_remote_from_git_output_with`] under the legacy name rule, for tests
/// about git output handling rather than about which hosts qualify.
#[cfg(test)]
pub(crate) fn github_remote_from_git_output(stdout: &[u8]) -> Option<GitHubRemote> {
    github_remote_from_git_output_with(stdout, &crate::gh::GithubHostPolicy::LegacyNameRule)
}

/// Removes exactly one trailing `\n`, and in particular not a carriage return in
/// front of it: on macOS and Linux a trailing `\r\n` means a remote whose own value
/// ends in a carriage return, and taking the `\r` off would delete a byte of it. Left
/// in place it is another control character, which the parser already refuses.
fn strip_git_record_terminator(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}

/// Extracts `"owner/repo"` from a GitHub remote URL: the scp-like SSH shorthand
/// (`[user@]github.com:owner/repo.git`, whose colon precedes any slash) and
/// scheme-qualified URLs with optional credentials and port. A value with neither
/// is a relative local path to git, so `github.com/owner/repo` is refused.
///
/// Git's deprecated `ftp`/`ftps`, `<helper>::<address>` and tilde-expanded ssh forms
/// are refused deliberately rather than overlooked.
#[cfg(test)]
fn parse_github_owner_repo(url: &str) -> Option<String> {
    parse_github_remote(url).map(|remote| remote.owner_repo)
}

/// The transport schemes a git remote URL may use, exactly as git spells them, case
/// sensitively; anything else is refused. The deprecated `ftp`/`ftps` and any
/// `<helper>::` remote helper are refused on purpose, since neither names GitHub.
/// It is also the second line of defence against an scp-like remote, whose host
/// would parse as a URL scheme.
const GIT_URL_SCHEMES: [&str; 6] = ["ssh", "git", "git+ssh", "ssh+git", "http", "https"];

/// The schemes for which git decodes the whole address BEFORE separating host from
/// path, so a percent escape in the authority can move that boundary: everything git
/// runs over ssh plus its native protocol; http and https split first, then decode.
const PERCENT_MOVES_THE_BOUNDARY: [&str; 4] = ["ssh", "git+ssh", "ssh+git", "git"];

/// The scheme spellings git runs over ssh, matched case sensitively; the native
/// protocol is absent because it is a different transport. Scoping exists for one
/// host: GitHub documents `ssh.github.com` for SSH and only for SSH.
const SSH_TRANSPORT_SCHEMES: [&str; 3] = ["ssh", "git+ssh", "ssh+git"];

/// [`parse_github_remote_with`] under the legacy name rule, for the grammar tests:
/// which spellings parse and which hosts qualify are separate questions, and pinning
/// these tests keeps them about the grammar alone.
#[cfg(test)]
fn parse_github_remote(url: &str) -> Option<GitHubRemote> {
    parse_github_remote_with(url, &crate::gh::GithubHostPolicy::LegacyNameRule)
}

/// [`parse_remote_address`] with the policy applied, discarding the reason.
#[cfg(test)]
fn parse_github_remote_with(
    url: &str,
    policy: &crate::gh::GithubHostPolicy,
) -> Option<GitHubRemote> {
    classify_github_remote(url, policy).allowed()
}

/// Parse a git remote address into the host and `owner/repo` it names: the GRAMMAR
/// only, because a caller has to tell "this is not an address" from "this is an
/// address on a host that is not allowed", which [`classify_github_remote`] answers.
pub(crate) fn parse_remote_address(url: &str) -> Option<GitHubRemote> {
    // The input is consumed EXACTLY, with no trimming: trimming would MANUFACTURE
    // matches out of values that are not GitHub remotes, since a remote can hold edge
    // whitespace and git would contact a host with a space in it.

    // 0. Refuse anything the URL parser would silently rewrite rather than read.
    if !remote_input_is_literal(url) {
        return None;
    }

    // 1. The scp-like SSH shorthand, `[user@]host:path`: SSH whenever the colon
    //    precedes any slash. Parsed by hand and tried FIRST, because it would
    //    otherwise be read as a URL whose scheme is the hostname.
    if let Some((authority, path)) = split_scp_like(url) {
        // The scp-like spelling is ssh by definition, so GitHub's documented
        // port-443 ssh host is legitimate here.
        let written_host = strip_remote_userinfo(authority).to_ascii_lowercase();
        let host = remote_api_host(&written_host, RemoteTransport::Ssh);
        // Git hands an scp-like path to ssh verbatim, so it is NOT
        // percent-decoded.
        return owner_repo_from_path(strip_boundary_slashes(path))
            .map(|owner_repo| GitHubRemote { host, owner_repo });
    }

    // 2. A real scheme goes through the URL parser, which separates credentials,
    //    ports and IPv6 literals and rejects a malformed authority.
    if let Ok(parsed) = Url::parse(url) {
        // The scheme is matched AS WRITTEN, case sensitively, as git does: anything but
        // its lowercase table is a remote helper's name (measured on git 2.55). The HOST
        // stays case insensitive, and `host:o/r` has no `://` and stops here.
        let raw_scheme = url.split_once("://")?.0;
        if !GIT_URL_SCHEMES.contains(&raw_scheme) {
            return None;
        }
        // The authority is read RAW too: a percent in it can move the boundary git
        // splits on, because the ssh transports decode first (measured on git 2.55)
        // while http and https split first; the web schemes allow a percent as a password.
        let raw_authority = raw_url_authority(url)?;
        if PERCENT_MOVES_THE_BOUNDARY.contains(&parsed.scheme()) && raw_authority.contains('%') {
            return None;
        }
        // Git's native protocol has no user component, unlike its ssh URL syntax, so a
        // `user@` here is part of the HOST: git looks up `user@github.com` on port 9418,
        // measured, and the crate would discard the user and answer for another host.
        if parsed.scheme() == "git" && raw_authority.contains('@') {
            return None;
        }
        // The ssh port belongs to the ssh service rather than the host's API, and
        // credentials must never reach a log line or a `gh` argument, so only the host is
        // taken; it is lowercased explicitly because a non-special scheme keeps its case.
        let written_host = parsed.host_str()?.to_ascii_lowercase();
        let host = remote_api_host(
            &written_host,
            if SSH_TRANSPORT_SCHEMES.contains(&raw_scheme) {
                RemoteTransport::Ssh
            } else {
                RemoteTransport::NotSsh
            },
        );
        // An ssh or git port is the transport's and is dropped; an http(s) port is part
        // of the server endpoint, and `gh` builds fixed API URLs, so keeping the host
        // would query a different server and it is refused instead.
        if matches!(parsed.scheme(), "http" | "https") && parsed.port().is_some() {
            return None;
        }
        // The path comes from the RAW input, not `Url::path()`, which canonicalises `.`
        // and `..` away and can name a repository the remote never mentioned.
        let raw_path = raw_url_path(url)?;
        // The SYNTACTIC boundary slashes come off BEFORE decoding: decoding first
        // erased decoded separators, so `/%2Fo/r` (three components) answered `o/r`.
        let raw_path = strip_boundary_slashes(raw_path);
        // Git percent-decodes the path of a URL, so `%2E` really is a dot. A
        // decoded SLASH is refused outright rather than counted as a separator.
        let path = decode_remote_path(raw_path)?;
        return owner_repo_from_path(&path).map(|owner_repo| GitHubRemote { host, owner_repo });
    }

    // 3. There is no third form: a value with neither a scheme nor the scp-like colon
    //    before any slash is a RELATIVE LOCAL PATH, so a bare `github.com/o/r` is refused
    //    (git runs git-upload-pack in a local folder, measured on 2.55).
    None
}

/// Whether a remote URL can be read literally, the only way it can be read truthfully:
/// the `url` crate DELETES embedded tab, newline and carriage return and strips edge
/// controls, so `ssh://git<LF>hub.com/o/r` would manufacture a GitHub match. Any ASCII
/// control, `?`, `#`, a raw backslash, or edge whitespace is refused up front.
fn remote_input_is_literal(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    if url.starts_with(char::is_whitespace) || url.ends_with(char::is_whitespace) {
        return false;
    }
    !url.bytes()
        .any(|b| b < 0x20 || b == 0x7f || b == b'?' || b == b'#' || b == b'\\')
}

/// The authority of a scheme-qualified remote, sliced from the ORIGINAL input between
/// the `://` and the `/` that ends it, because the `url` crate has already decoded
/// and split it and both steps can hide where git would have cut.
fn raw_url_authority(url: &str) -> Option<&str> {
    let after_scheme = url.split_once("://")?.1;
    Some(match after_scheme.find('/') {
        Some(slash) => &after_scheme[..slash],
        None => after_scheme,
    })
}

/// The path of a scheme-qualified remote, sliced from the ORIGINAL input so no
/// normalisation reaches it; the first `/` after `://` starts it, since userinfo and
/// an IPv6 literal cannot hold an unescaped `/`.
fn raw_url_path(url: &str) -> Option<&str> {
    let after_scheme = url.split_once("://")?.1;
    let slash = after_scheme.find('/')?;
    Some(&after_scheme[slash..])
}

/// Whether a decoded owner or repository name can be handed to `gh` in `--repo`.
///
/// Deliberately a rejection list, because an enterprise host may use names a strict
/// allow-list would refuse. Refused: an empty component, `.` and `..`, and any control
/// character or whitespace, since those survive percent-decoding into a command
/// argument and a log line.
fn remote_component_is_usable(component: &str) -> bool {
    !component.is_empty()
        && component != "."
        && component != ".."
        && !component
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
}

/// Splits `[user@]host:path` into its authority and path for git's scp-like SSH
/// shorthand: a colon before any slash that is neither `://` nor the `::` of a helper.
fn split_scp_like(url: &str) -> Option<(&str, &str)> {
    let colon = url.find(':')?;
    let (authority, rest) = url.split_at(colon);
    let rest = &rest[1..];
    if authority.is_empty() || authority.contains('/') || rest.starts_with("//") {
        return None;
    }
    // A SECOND colon right after the first is git's remote-helper syntax,
    // `<transport>::<address>`, measured on git 2.55 to fail without touching ssh, so
    // `github.com::o/r` must not read as scp-like; `ssh://[::1]/o/r` still does.
    if rest.starts_with(':') {
        return None;
    }
    Some((authority, rest))
}

/// Drops any `user[:password]@` prefix from a remote's authority. Credentials
/// embedded in a remote URL must never reach the parsed host, which is logged
/// and handed to `gh` as a command argument.
fn strip_remote_userinfo(authority: &str) -> &str {
    match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    }
}

/// Removes the SYNTACTIC slashes at the two ends of a remote's path: at most one at
/// each end, never more, and before any percent-decoding, because trimming every slash
/// erased a decoded separator and made `/%2Fo/r` answer `o/r`.
fn strip_boundary_slashes(path: &str) -> &str {
    let path = path.strip_prefix('/').unwrap_or(path);
    path.strip_suffix('/').unwrap_or(path)
}

/// Percent-decodes a remote's path one raw segment at a time, refusing the whole path
/// if any segment decodes to something containing a slash: a GitHub name never holds
/// one, so `octocat%2FHello-World` names a single segment and answering
/// `octocat/Hello-World` would send `gh` after a repository the remote never named.
fn decode_remote_path(raw_path: &str) -> Option<String> {
    let mut decoded: Vec<String> = Vec::new();
    for segment in raw_path.split('/') {
        let segment = percent_decode_str(segment).decode_utf8().ok()?;
        if segment.contains('/') {
            return None;
        }
        decoded.push(segment.into_owned());
    }
    Some(decoded.join("/"))
}

/// Takes `owner/repo` from a remote's path, already stripped of boundary slashes,
/// tolerating a `.git` suffix; EXACTLY two components, because to git the whole path is
/// the repository path and a third segment names something else, which answering
/// `owner/repo` would hide. The input is never an address bar, so no browser route.
fn owner_repo_from_path(path: &str) -> Option<String> {
    let mut segments = path.split('/');
    let owner = segments.next()?;
    let repo = segments.next()?;
    if segments.next().is_some() {
        return None;
    }
    // GitHub does not allow a repository literally named `.git`, so a bare
    // `.git` segment is the suffix and leaves no repository name behind.
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if !remote_component_is_usable(owner) || !remote_component_is_usable(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// GitHub's documented second SSH endpoint, offered for networks that block
/// port 22 and normally written with an explicit `:443`. It is the same GitHub,
/// reached over a different port.
const GITHUB_SSH_ALT_HOST: &str = "ssh.github.com";

/// Whether a remote is reached over ssh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteTransport {
    /// An ssh remote (scp-like or an ssh scheme).
    Ssh,
    /// Any other transport.
    NotSsh,
}

/// The host to ASK ABOUT for a remote, which is not always the host written in it:
/// `ssh.github.com` becomes `github.com`, because `gh` knows it as an API host. It
/// applies only over ssh and is matched exactly, so `x.ssh.github.com` is refused;
/// whether dux may hand the host to `gh` is [`classify_github_remote`]'s answer.
fn remote_api_host(host: &str, transport: RemoteTransport) -> String {
    // `gh` has never heard of `ssh.github.com`, so the name that has to be
    // checked against the policy, and handed onwards, is `github.com`.
    if transport == RemoteTransport::Ssh && host == GITHUB_SSH_ALT_HOST {
        "github.com".to_string()
    } else {
        host.to_string()
    }
}

fn sync_entry(source: &Path, destination: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        sync_symlink(source, destination)?;
        return Ok(());
    }

    let source_mode = metadata.permissions().mode();

    if file_type.is_dir() {
        // The status-driven copy expands directories into per-file records
        // before syncing, so a directory reaching this point is a caller bug.
        return Err(anyhow!(
            "sync_entry called on a directory: {}",
            source.display()
        ));
    }

    // Copy through an explicitly-moded handle so the destination never exists with
    // default umask permissions, and a symlink swapped in between checks cannot redirect.
    if let Ok(destination_meta) = fs::symlink_metadata(destination) {
        let dest_type = destination_meta.file_type();
        if dest_type.is_dir() || dest_type.is_symlink() {
            remove_path(destination)?;
        }
    }

    let mut input = fs::File::open(source)?;
    let mut output = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(source_mode)
        .open(destination)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            // Truncate a surviving file through a handle opened O_NOFOLLOW, so
            // a symlink swapped in since the cleanup is refused.
            let file = OpenOptions::new()
                .write(true)
                .truncate(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(destination)?;
            file.set_permissions(metadata.permissions())?;
            file
        }
        Err(err) => return Err(err.into()),
    };
    io::copy(&mut input, &mut output)?;
    Ok(())
}

fn sync_symlink(source: &Path, destination: &Path) -> Result<()> {
    let target = fs::read_link(source)?;
    if let Ok(existing_target) = fs::read_link(destination)
        && existing_target == target
    {
        return Ok(());
    }
    if destination.exists() || fs::symlink_metadata(destination).is_ok() {
        remove_path(destination)?;
    }
    symlink(&target, destination)?;
    Ok(())
}

fn remove_path(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bound the network commands get in tests: long enough never to
    /// matter, so a test that hangs still ends.
    const TEST_NETWORK_TIMEOUT: Option<std::time::Duration> =
        Some(std::time::Duration::from_secs(60));

    /// Once the deadline of the reads has passed, a read fails saying dux did
    /// not finish looking in time and starts nothing; a mark taken inside
    /// keeps that deadline.
    #[test]
    fn no_read_starts_once_the_deadline_has_passed() {
        let dir = crate::test_scratch::ScratchDir::new();
        let ran = dir.path().join("ran");
        let _outer = reads_limited_to(std::time::Duration::ZERO);
        let _inner = reads_limited_to(std::time::Duration::from_secs(60));

        let read = read_output(
            Command::new("sh")
                .arg("-c")
                .arg("touch \"$1\"")
                .arg("sh")
                .arg(&ran),
        );

        let err = read.expect_err("the deadline has passed");
        assert_eq!(
            unpushed_count_failure_text(&err),
            "dux did not finish looking within 0 seconds"
        );
        assert!(!ran.exists(), "a read started after the deadline");
    }

    /// A repository with a remote-tracking ref, whose read of whether it has
    /// one was never started as the time to look had run out: the count of no
    /// branches says it could not count, never that the repository has no
    /// remote.
    #[test]
    fn a_remote_read_that_never_ran_is_no_answer_that_there_is_no_remote() {
        let repo = init_test_repo();
        run_git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        let _limit = reads_limited_to(std::time::Duration::ZERO);

        let counted = unpushed_commit_count(repo.path(), &[]);

        assert!(counted.is_err(), "{counted:?}");
    }

    thread_local! {
        static COMMITS_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// A count of commits that are on branches, whose read of the commits
    /// answered and whose time to look then ran out before its read of
    /// whether the repository has a remote: the count says it could not
    /// count, never that the repository has no remote.
    #[test]
    fn a_remote_read_skipped_after_the_commits_were_read_leaves_the_count_open() {
        let repo = init_test_repo();
        let head = rev_parse(repo.path(), "HEAD");
        let limit = std::time::Duration::from_secs(2);
        let _limit = reads_limited_to(limit);
        BETWEEN_COUNT_READS.set(Some(|| {
            COMMITS_READ.set(true);
            std::thread::sleep(read_time_left().expect("a deadline"));
        }));

        let counted = unpushed_commits_at(repo.path(), &[head.as_str()], &[]);

        BETWEEN_COUNT_READS.set(None);
        assert!(COMMITS_READ.get(), "the commits were never read");
        let err = counted.expect_err("the count says there is no remote");
        assert_eq!(
            unpushed_count_failure_text(&err),
            did_not_finish_looking(limit)
        );
    }

    #[test]
    fn display_path_relative_strips_the_base_dir() {
        let base = Some("/home/patrick");
        assert_eq!(
            display_path_relative_to("/home/patrick/proj/a", base),
            "proj/a"
        );
        // A trailing slash on the base is tolerated.
        assert_eq!(
            display_path_relative_to("/home/patrick/proj", Some("/home/patrick/")),
            "proj"
        );
        // Boundary-safe: a shared prefix that is not a path boundary is not stripped.
        assert_eq!(
            display_path_relative_to("/home/patrickson/x", base),
            "/home/patrickson/x"
        );
        // Not under base, exactly the base, or no base: unchanged.
        assert_eq!(display_path_relative_to("/etc/hosts", base), "/etc/hosts");
        assert_eq!(
            display_path_relative_to("/home/patrick", base),
            "/home/patrick"
        );
        assert_eq!(display_path_relative_to("/a/b", None), "/a/b");
    }

    #[test]
    fn is_under_checks_real_paths() {
        let tmp = std::env::temp_dir();
        let child = tmp.join("is_under_test_child");
        std::fs::create_dir_all(&child).unwrap();
        assert!(is_under(&tmp, &child));
        std::fs::remove_dir(&child).unwrap();
    }

    #[test]
    fn is_under_rejects_nonexistent_candidate() {
        let tmp = std::env::temp_dir();
        assert!(!is_under(&tmp, Path::new("/nonexistent/path/xyz")));
    }

    // --- resolve_worktree_path: CurDir (`.`) rejection ---
    //
    // A literal `.` component is never legitimate in a UI-supplied path: it has
    // no meaning a client should be sending, and (as
    // `worktree_file::tests::delete_refuses_curdir_component` pins) it
    // can make `symlink_metadata` dereference a preceding symlink and make
    // `Path::parent()` strip the symlink component from containment checks.
    // Reject it lexically at this shared boundary, same as ParentDir.

    #[test]
    fn resolve_worktree_path_rejects_bare_dot() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve_worktree_path(dir.path(), ".").is_err());
    }

    #[test]
    fn resolve_worktree_path_rejects_dot_as_middle_component() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        assert!(resolve_worktree_path(dir.path(), "a/./b").is_err());
    }

    #[test]
    fn resolve_worktree_path_rejects_trailing_dot_component() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        assert!(resolve_worktree_path(dir.path(), "a/.").is_err());
    }

    #[test]
    fn resolve_worktree_path_still_accepts_a_plain_relative_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        assert!(resolve_worktree_path(dir.path(), "a/b").is_ok());
    }

    #[test]
    fn docker_name_uses_dash() {
        assert!(docker_style_name().contains('-'));
    }

    // ── Helpers for git-backed tests ─────────────────────────────

    /// A repository whose `.gitmodules` says `ignore = all` for `sub`, whose
    /// config sets `diff.ignoreSubmodules = all` and
    /// `status.showUntrackedFiles = no`, and whose checked-out submodule has an
    /// edited file: a change every view dux parses must still see. Measured on
    /// git 2.55: plain `git status --porcelain=v1` prints nothing here, and
    /// with `--ignore-submodules=none` it prints ` M sub`.
    fn repo_with_an_ignored_submodule_change() -> tempfile::TempDir {
        let repo = init_test_repo();
        let p = repo.path();
        let sub = p.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        run_git(&sub, &["init", "-q", "-b", "main"]);
        std::fs::write(sub.join("f"), "one\n").unwrap();
        run_git(&sub, &["add", "f"]);
        run_git(
            &sub,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "a",
            ],
        );
        std::fs::write(
            p.join(".gitmodules"),
            "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n\tignore = all\n",
        )
        .unwrap();
        run_git(p, &["add", ".gitmodules"]);
        let id = head_commit(&sub).unwrap();
        run_git(
            p,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{id},sub"),
            ],
        );
        run_git(p, &["commit", "-q", "-m", "a submodule"]);
        run_git(p, &["config", "diff.ignoreSubmodules", "all"]);
        run_git(p, &["config", "status.showUntrackedFiles", "no"]);
        std::fs::write(sub.join("f"), "two\n").unwrap();
        repo
    }

    /// The listing a decision reads (the discard classification, the commit
    /// preflight, which paths a stage, unstage or discard may touch) sees
    /// every submodule change, whatever the repository says to ignore.
    #[test]
    fn the_decision_listing_sees_a_submodule_the_repository_says_to_ignore() {
        let repo = repo_with_an_ignored_submodule_change();
        std::fs::write(repo.path().join("untracked.txt"), "new\n").unwrap();
        let (_, unstaged) = changed_files_for_decisions(repo.path()).unwrap();
        assert!(
            unstaged.iter().any(|file| file.path == "sub"),
            "the submodule change is listed: {unstaged:?}"
        );
        assert!(
            unstaged.iter().any(|file| file.path == "untracked.txt"),
            "and untracked files despite status.showUntrackedFiles=no: {unstaged:?}"
        );
    }

    /// The listing the Changes views render honours the repository's own
    /// `ignore = all`, as it did before the decision listing existed.
    #[test]
    fn the_display_listing_honours_a_submodule_the_repository_says_to_ignore() {
        let repo = repo_with_an_ignored_submodule_change();
        std::fs::write(repo.path().join("untracked.txt"), "new\n").unwrap();
        let (staged, unstaged) = changed_files_for_display(repo.path()).unwrap();
        assert!(
            !staged
                .iter()
                .chain(&unstaged)
                .any(|file| file.path == "sub"),
            "the ignored submodule is not a row: {staged:?} {unstaged:?}"
        );
        assert!(
            unstaged.iter().any(|file| file.path == "untracked.txt"),
            "untracked files still show despite status.showUntrackedFiles=no: {unstaged:?}"
        );
    }

    /// When the only staged change is an ignored submodule's new pointer, git
    /// commits it, so the preflight lets the commit through rather than
    /// saying nothing is staged.
    #[test]
    fn the_commit_preflight_allows_a_staged_ignored_submodule_pointer() {
        let repo = repo_with_an_ignored_submodule_change();
        let sub = repo.path().join("sub");
        run_git(
            &sub,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-am",
                "b",
            ],
        );
        let id = head_commit(&sub).unwrap();
        run_git(
            repo.path(),
            &["update-index", "--cacheinfo", &format!("160000,{id},sub")],
        );
        assert!(matches!(
            commit_preflight(repo.path(), "move the submodule"),
            CommitPreflight::Ready
        ));
        run_git(
            repo.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "move the submodule",
            ],
        );
        let committed = test_support::git_command()
            .args(["rev-parse", "HEAD:sub"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&committed.stdout).trim(),
            id,
            "git committed the pointer"
        );
    }

    #[test]
    fn a_submodule_the_repository_says_to_ignore_still_makes_a_worktree_dirty() {
        let repo = repo_with_an_ignored_submodule_change();
        assert!(worktree_is_dirty(repo.path()).unwrap());
    }

    /// `diff.ignoreSubmodules` alone, with no `ignore` in `.gitmodules`, hides a
    /// submodule's change from the line counts as it does from `git diff`.
    #[test]
    fn the_line_counts_honour_diff_ignore_submodules_alone() {
        let repo = repo_with_an_ignored_submodule_change();
        std::fs::write(
            repo.path().join(".gitmodules"),
            "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n",
        )
        .unwrap();
        let worktree = repo.path().to_string_lossy();
        assert!(
            !unstaged_numstat(worktree.as_ref()).contains_key("sub"),
            "no line counts for a submodule diff.ignoreSubmodules ignores"
        );
        run_git(repo.path(), &["config", "diff.ignoreSubmodules", "none"]);
        assert!(
            unstaged_numstat(worktree.as_ref()).contains_key("sub"),
            "and its counts back once the setting is none"
        );
    }

    /// The views that only show (line counts, the file-info panel's status)
    /// keep honouring the repository's own `ignore = all`,
    /// as they did before the move check existed.
    #[test]
    fn the_display_views_honour_a_submodule_the_repository_says_to_ignore() {
        let repo = repo_with_an_ignored_submodule_change();
        assert!(
            !unstaged_numstat(&repo.path().to_string_lossy()).contains_key("sub"),
            "no line counts for the ignored submodule"
        );
        assert!(
            file_status(repo.path(), "sub")
                .unwrap()
                .is_some_and(|codes| codes.staged.is_none() && codes.unstaged.is_none()),
            "the info panel reads it as clean"
        );
        run_git(
            &repo.path().join("sub"),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-am",
                "b",
            ],
        );
        let id = head_commit(&repo.path().join("sub")).unwrap();
        run_git(
            repo.path(),
            &["update-index", "--cacheinfo", &format!("160000,{id},sub")],
        );
        assert!(
            !staged_numstat(&repo.path().to_string_lossy(), &[]).contains_key("sub"),
            "and the staged line counts leave it out"
        );
    }

    fn init_test_repo() -> tempfile::TempDir {
        let dir = init_test_repo_no_commit();
        let p = dir.path();
        let run = |args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(p)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["commit", "--allow-empty", "-m", "init"]);
        dir
    }

    /// A bare `remote.git` inside `repo`, registered as its `origin`; answers the
    /// remote's path.
    fn bare_origin(repo: &Path) -> PathBuf {
        let remote = repo.join("remote.git");
        run_git(repo, &["init", "--bare", remote.to_string_lossy().as_ref()]);
        run_git(
            repo,
            &["remote", "add", "origin", remote.to_string_lossy().as_ref()],
        );
        remote
    }

    fn worktree_git(wt: &Path) -> impl Fn(&[&str]) + '_ {
        move |args: &[&str]| {
            let out = test_support::git_command()
                .args(["-C", wt.to_string_lossy().as_ref()])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn add_worktree(repo: &Path, branch: &str) -> PathBuf {
        let wt = repo.join(format!("wt-{branch}"));
        let out = test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "worktree",
                "add",
                "-b",
                branch,
                wt.to_string_lossy().as_ref(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        wt
    }

    #[test]
    fn worktree_files_lists_tracked_untracked_and_loose_ignored_but_collapses_ignored_dirs() {
        let repo = init_test_repo();
        let p = repo.path();
        let g = |args: &[&str]| {
            test_support::git_command()
                .args(args)
                .current_dir(p)
                .output()
                .unwrap();
        };
        std::fs::write(p.join("tracked.txt"), "a").unwrap();
        std::fs::create_dir(p.join("src")).unwrap();
        std::fs::write(p.join("src/main.rs"), "fn main() {}").unwrap();
        g(&["add", "tracked.txt", "src/main.rs"]);
        g(&["commit", "-m", "add tracked"]);
        std::fs::write(p.join("untracked.txt"), "b").unwrap();
        // Ignore a loose file, an entire directory, AND a glob that matches a file
        // sitting in an otherwise-tracked directory (src/).
        std::fs::write(p.join(".gitignore"), "ignored.txt\nnode_modules/\n*.log\n").unwrap();
        std::fs::write(p.join("ignored.txt"), "c").unwrap();
        std::fs::create_dir(p.join("node_modules")).unwrap();
        std::fs::write(p.join("node_modules/dep.js"), "d").unwrap();
        std::fs::write(p.join("src/debug.log"), "e").unwrap();

        let result = worktree_files(p, crate::config::DEFAULT_SEARCH_INDEX_MAX_FILES).unwrap();
        let files = result.files;
        assert!(files.contains(&"tracked.txt".to_string()));
        assert!(files.contains(&"untracked.txt".to_string()));
        assert!(files.contains(&".gitignore".to_string()));
        // A loose gitignored FILE is surfaced so the editor can open it.
        assert!(
            files.contains(&"ignored.txt".to_string()),
            "loose ignored file should be listed: {files:?}"
        );
        // An ignored file inside a directory that ALSO has tracked content is
        // listed too (the walk is filesystem-based, not git-based).
        assert!(
            files.contains(&"src/debug.log".to_string()),
            "ignored file in a partially-tracked dir should be listed: {files:?}"
        );
        // Fully-ignored directory contents are listed: the walk reads the
        // filesystem, not `git ls-files`.
        assert!(
            files.iter().any(|f| f.starts_with("node_modules")),
            "walkdir lists ignored directory contents: {files:?}"
        );
        assert!(
            files.iter().any(|f| f.starts_with(".git/")),
            "walkdir lists git internals: {files:?}"
        );
    }

    #[test]
    fn worktree_files_walk_lists_git_internals_and_ignored_dir_contents() {
        let repo = init_test_repo();
        let p = repo.path();
        let g = |args: &[&str]| {
            test_support::git_command()
                .args(args)
                .current_dir(p)
                .output()
                .unwrap();
        };
        // A tracked file and a fully-ignored directory with content.
        std::fs::write(p.join("src.rs"), "fn main() {}").unwrap();
        g(&["add", "src.rs"]);
        g(&["commit", "-m", "add file"]);
        std::fs::write(p.join(".gitignore"), "node_modules/\n").unwrap();
        std::fs::create_dir(p.join("node_modules")).unwrap();
        std::fs::write(p.join("node_modules/dep.js"), "x").unwrap();
        // .git/config always exists in an initialized repo.

        let result = worktree_files(p, crate::config::DEFAULT_SEARCH_INDEX_MAX_FILES).unwrap();

        assert!(
            result.files.contains(&"src.rs".to_string()),
            "files: {:?}",
            result.files
        );
        // The walk reads the filesystem, so ignored directory contents appear.
        assert!(
            result.files.contains(&"node_modules/dep.js".to_string()),
            "ignored dir contents must appear: {:?}",
            result.files
        );
        assert!(
            result.files.iter().any(|f| f.starts_with(".git/config")),
            ".git/config must be listed: {:?}",
            result.files
        );
        assert!(
            !result.files.iter().any(|f| f.starts_with(".git/objects")),
            ".git/objects must be excluded: {:?}",
            result.files
        );
        assert!(
            !result.files.iter().any(|f| f.starts_with(".git/logs")),
            ".git/logs must be excluded: {:?}",
            result.files
        );
        assert!(!result.truncated, "small repo must not be truncated");
    }

    #[test]
    fn list_dir_root_lists_every_child_including_dotfiles_and_git() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        std::fs::write(wt.join("Cargo.toml"), "x").unwrap();
        std::fs::write(wt.join("CLAUDE.md"), "x").unwrap();
        std::fs::create_dir(wt.join(".git")).unwrap();
        std::fs::write(wt.join(".git/config"), "[core]\n").unwrap();
        std::fs::create_dir(wt.join(".superpowers")).unwrap();
        std::fs::create_dir(wt.join("crates")).unwrap();

        let names: Vec<String> = list_dir(wt, "")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        for expected in ["Cargo.toml", "CLAUDE.md", ".git", ".superpowers", "crates"] {
            assert!(
                names.contains(&expected.to_string()),
                "missing {expected} in {names:?}"
            );
        }
    }

    /// `list_dir` is structurally immune to a huge sibling subtree: it does a
    /// single `read_dir` on exactly the requested directory, never recurses,
    /// and never caps. A 1000-file sibling can't discriminate that property
    /// on its own (any number would pass); it just exercises the shape.
    #[test]
    fn list_dir_root_is_unaffected_by_a_huge_sibling_subtree() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        std::fs::write(wt.join("Cargo.toml"), "x").unwrap();
        let big = wt.join("target");
        std::fs::create_dir(&big).unwrap();
        for i in 0..1000 {
            std::fs::write(big.join(format!("f{i}")), "x").unwrap();
        }
        // list_dir("") reads ONLY the root dir, so `target`'s size is
        // irrelevant and Cargo.toml is always present, whatever readdir order.
        let names: Vec<String> = list_dir(wt, "")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert!(names.contains(&"Cargo.toml".to_string()));
        assert!(names.contains(&"target".to_string()));
        assert_eq!(
            names.len(),
            2,
            "root listing must not include descendants: {names:?}"
        );
    }

    #[test]
    fn list_dir_sorts_dirs_first_then_files_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        std::fs::write(wt.join("Zoo.txt"), "x").unwrap();
        std::fs::write(wt.join("apple.txt"), "x").unwrap();
        std::fs::create_dir(wt.join("Beta")).unwrap();
        std::fs::create_dir(wt.join("alpha")).unwrap();
        let names: Vec<String> = list_dir(wt, "")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, vec!["alpha", "Beta", "apple.txt", "Zoo.txt"]);
    }

    #[test]
    fn list_dir_reports_child_paths_relative_to_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        std::fs::create_dir_all(wt.join("a/b")).unwrap();
        std::fs::write(wt.join("a/b/c.rs"), "x").unwrap();
        let entries = list_dir(wt, "a/b").unwrap();
        let c = entries.iter().find(|e| e.name == "c.rs").unwrap();
        assert_eq!(c.path, "a/b/c.rs");
        assert!(!c.is_dir && !c.expandable);
    }

    #[test]
    fn list_dir_lists_under_dot_git() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        std::fs::create_dir_all(wt.join(".git/objects")).unwrap();
        std::fs::write(wt.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let names: Vec<String> = list_dir(wt, ".git")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert!(names.contains(&"HEAD".to_string()));
        assert!(names.contains(&"objects".to_string()));
    }

    #[test]
    fn list_dir_rejects_traversal_and_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list_dir(dir.path(), "..").is_err());
        assert!(list_dir(dir.path(), "../etc").is_err());
        assert!(list_dir(dir.path(), "/etc").is_err());
    }

    /// A repository left out of a stage is named in the pathspec by its own
    /// bytes, so a name that is not UTF-8 is excluded as it is.
    #[test]
    fn a_repository_whose_name_is_not_utf8_is_excluded_by_its_bytes() {
        assert_eq!(
            exclude_spec(b"vendor/caf\xe9"),
            b":(exclude,literal)vendor/caf\xe9".to_vec()
        );
    }

    /// The dedupe on its own, from names that are not UTF-8 built in memory,
    /// so it runs where the file system refuses such names (macOS).
    #[test]
    fn two_non_utf8_names_that_read_alike_keep_one_row() {
        use std::os::unix::ffi::OsStrExt;
        let row = |raw: &[u8]| {
            let name = std::ffi::OsStr::from_bytes(raw)
                .to_string_lossy()
                .into_owned();
            DirEntryInfo {
                path: name.clone(),
                name,
                is_dir: false,
                is_symlink: false,
                expandable: false,
            }
        };
        let mut entries = vec![row(b"\xff"), row(b"\xfe"), row(b"plain")];
        drop_lossy_duplicates(&mut entries);
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["\u{fffd}", "plain"]);
    }

    // Linux only: APFS, the macOS file system, refuses a name that is not
    // UTF-8 (EILSEQ), so this fixture cannot be built on a Mac. The dedupe
    // runs there in `two_non_utf8_names_that_read_alike_keep_one_row`.
    #[cfg(target_os = "linux")]
    #[test]
    fn list_dir_dedupes_names_that_collide_after_lossy_utf8_conversion() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let dir = tempfile::tempdir().unwrap();
        // Two distinct single-byte names, both invalid UTF-8 on their own, that
        // `to_string_lossy()` both collapse to the same single replacement
        // character (U+FFFD), a real filesystem collision the tree UI (which
        // keys rows by path) must never see duplicated.
        let name_a = OsString::from_vec(vec![0xFF]);
        let name_b = OsString::from_vec(vec![0xFE]);
        std::fs::write(dir.path().join(&name_a), "a").unwrap();
        std::fs::write(dir.path().join(&name_b), "b").unwrap();

        let entries = list_dir(dir.path(), "").unwrap();
        let mut paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        paths.sort_unstable();
        let unique_count = {
            let mut deduped = paths.clone();
            deduped.dedup();
            deduped.len()
        };
        assert_eq!(
            entries.len(),
            unique_count,
            "list_dir must never return two entries with the same path: {entries:?}"
        );
    }

    #[test]
    fn list_dir_symlinked_dir_escaping_worktree_is_not_expandable() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("secret")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("escape"))
            .unwrap();
        let e = list_dir(dir.path(), "")
            .unwrap()
            .into_iter()
            .find(|e| e.name == "escape")
            .unwrap();
        assert!(e.is_symlink);
        assert!(
            !e.expandable,
            "an escaping symlinked dir must not be expandable"
        );
        assert!(list_dir(dir.path(), "escape").is_err());
    }

    #[test]
    fn list_dir_in_worktree_symlinked_dir_is_expandable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("real")).unwrap();
        std::fs::write(dir.path().join("real/x.txt"), "x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
        let e = list_dir(dir.path(), "")
            .unwrap()
            .into_iter()
            .find(|e| e.name == "link")
            .unwrap();
        assert!(e.is_symlink && e.is_dir && e.expandable);
        let names: Vec<String> = list_dir(dir.path(), "link")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert!(names.contains(&"x.txt".to_string()));
    }

    #[test]
    fn rooted_files_prunes_dot_directories_but_keeps_plain_dotfiles() {
        // A terminal-rooted editor can be pointed at a home directory, where the
        // dot directories are caches and state nobody searches for source in. The
        // files themselves stay: a `.bashrc` is exactly what someone opens.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join(".bashrc"), "x").unwrap();
        std::fs::write(p.join("notes.md"), "x").unwrap();
        std::fs::create_dir(p.join(".cache")).unwrap();
        std::fs::write(p.join(".cache/blob"), "x").unwrap();
        std::fs::create_dir_all(p.join("code/.git")).unwrap();
        std::fs::write(p.join("code/.git/HEAD"), "x").unwrap();
        std::fs::write(p.join("code/main.rs"), "x").unwrap();

        let result = rooted_files(p, crate::config::DEFAULT_SEARCH_INDEX_MAX_FILES).unwrap();

        assert!(result.files.contains(&".bashrc".to_string()));
        assert!(result.files.contains(&"notes.md".to_string()));
        assert!(result.files.contains(&"code/main.rs".to_string()));
        assert!(
            !result.files.iter().any(|f| f.starts_with(".cache/")),
            "a dot directory at the root must be pruned: {:?}",
            result.files
        );
        assert!(
            !result.files.iter().any(|f| f.contains("/.git/")),
            "a nested dot directory must be pruned too: {:?}",
            result.files
        );
    }

    #[test]
    fn rooted_files_keeps_the_cap_and_the_truncated_flag() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::create_dir(p.join("bulk")).unwrap();
        for i in 0..25 {
            std::fs::write(p.join(format!("bulk/f{i}.txt")), "x").unwrap();
        }
        let result = rooted_files(p, 20).unwrap();
        assert!(result.truncated);
        assert_eq!(result.files.len(), 20);
    }

    #[test]
    fn worktree_files_still_walks_into_dot_directories() {
        // The worktree walk is unchanged: the editor opens `.git/config` and a
        // project's own dot directories through the search box today.
        let repo = init_test_repo();
        let p = repo.path();
        std::fs::create_dir(p.join(".config")).unwrap();
        std::fs::write(p.join(".config/tool.toml"), "x").unwrap();
        let result = worktree_files(p, crate::config::DEFAULT_SEARCH_INDEX_MAX_FILES).unwrap();
        assert!(result.files.contains(&".config/tool.toml".to_string()));
    }

    #[test]
    fn worktree_files_walk_sets_truncated_when_cap_exceeded() {
        let repo = init_test_repo();
        let p = repo.path();
        std::fs::create_dir(p.join("bulk")).unwrap();
        for i in 0..25 {
            std::fs::write(p.join(format!("bulk/f{i}.txt")), "x").unwrap();
        }
        let result = worktree_files(p, 20).unwrap();
        assert!(result.truncated, "must set truncated when walk exceeds cap");
        assert_eq!(result.files.len(), 20, "must return exactly cap entries");
    }

    #[test]
    fn worktree_files_zero_cap_never_truncates() {
        let repo = init_test_repo();
        let p = repo.path();
        std::fs::create_dir(p.join("bulk")).unwrap();
        for i in 0..50 {
            std::fs::write(p.join(format!("bulk/f{i}.txt")), "x").unwrap();
        }
        let result = worktree_files(p, 0).unwrap();
        assert!(!result.truncated, "max_files == 0 must disable the cap");
        assert!(
            result
                .files
                .iter()
                .filter(|f| f.starts_with("bulk/"))
                .count()
                == 50,
            "all bulk files must be listed: {}",
            result.files.len()
        );
    }

    #[test]
    fn parse_worktree_list_porcelain_z_handles_branches_detached_and_spaces() {
        let input = b"worktree /repo/main checkout\0HEAD 1111111111111111111111111111111111111111\0branch refs/heads/main\0\0worktree /repo/feature\0HEAD 2222222222222222222222222222222222222222\0branch refs/heads/feature/x\0\0worktree /repo/detached\0HEAD abcdef1234567890\0detached\0\0";

        let entries = parse_worktree_list_porcelain_z(input);

        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, PathBuf::from("/repo/main checkout"));
        assert_eq!(entries[0].branch_name.as_deref(), Some("main"));
        assert_eq!(entries[0].label(), "main");
        assert_eq!(entries[1].branch_name.as_deref(), Some("feature/x"));
        assert_eq!(entries[2].branch_name, None);
        assert!(entries[2].detached);
        assert_eq!(entries[2].label(), "detached abcdef1");
    }

    /// git lists the main working tree first; a bare repository's own entry
    /// comes first instead and is no working tree, and `locked` and `prunable`
    /// are read with or without the reason git may print after them.
    #[test]
    fn parse_worktree_list_porcelain_z_reads_main_bare_locked_and_prunable() {
        let input = b"worktree /repo.git\0bare\0\0worktree /a\0HEAD 1111\0branch refs/heads/a\0locked\0\0worktree /b\0HEAD 2222\0branch refs/heads/b\0locked moved to a stick\0prunable gitdir file points to non-existent location\0\0";
        let entries = parse_worktree_list_porcelain_z(input);
        let flags = entries
            .iter()
            .map(|e| (e.role, e.locked, e.prunable))
            .collect::<Vec<_>>();
        assert_eq!(
            flags,
            [
                (WorktreeRole::Bare, false, false),
                (WorktreeRole::Linked, true, false),
                (WorktreeRole::Linked, true, true)
            ]
        );

        let entries = parse_worktree_list_porcelain_z(
            b"worktree /main\0HEAD 1111\0branch refs/heads/main\0\0worktree /linked\0HEAD 2222\0detached\0\0",
        );
        assert_eq!(entries[0].role, WorktreeRole::Main);
        assert_eq!(entries[1].role, WorktreeRole::Linked);
        assert!(entries[1].detached);
    }

    /// What `git worktree list` says of a real repository's worktrees: the
    /// main one, a locked one and one whose folder is gone.
    #[test]
    fn list_worktrees_marks_the_main_a_locked_and_a_prunable_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main"]);
        run_git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let locked = root.join("locked");
        let gone = root.join("gone");
        for (branch, path) in [("locked", &locked), ("gone", &gone)] {
            run_git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    branch,
                    path.to_str().unwrap(),
                ],
            );
        }
        run_git(&repo, &["worktree", "lock", locked.to_str().unwrap()]);
        fs::remove_dir_all(&gone).unwrap();

        let listed = list_worktrees(&repo).unwrap();
        let find = |path: &Path| listed.iter().find(|e| e.path == path).unwrap();
        let flags = |path: &Path| (find(path).role, find(path).locked, find(path).prunable);
        assert_eq!(flags(&repo), (WorktreeRole::Main, false, false));
        assert_eq!(flags(&locked), (WorktreeRole::Linked, true, false));
        assert_eq!(flags(&gone), (WorktreeRole::Linked, false, true));
    }

    /// A worktree path keeps git's bytes, and a refname git printed as bytes
    /// that are not UTF-8 is left out rather than rebuilt into a name dux would
    /// offer by a lossy decode.
    #[test]
    fn parse_ref_worktree_records_keeps_path_bytes_and_drops_a_name_that_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let input = b"refs/heads/main\0/base/rep\xFFo\0\nrefs/heads/feat\xFF\0/base/other\0\n";
        let records = parse_ref_worktree_records(input);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, "refs/heads/main");
        assert_eq!(
            records[0].1,
            Path::new("/base").join(std::ffi::OsStr::from_bytes(b"rep\xFFo"))
        );
    }

    #[test]
    fn worktree_paths_and_a_repository_root_keep_their_exact_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"caf\xe9 ");
        let entries = parse_worktree_list_porcelain_z(b"worktree /repo/caf\xe9 \0HEAD 1111\0\0");
        assert_eq!(entries[0].path, Path::new("/repo").join(name));

        // APFS refuses a name that is not UTF-8, so on macOS the folder keeps
        // only the trailing space.
        let folder = if cfg!(target_os = "macos") {
            std::ffi::OsStr::new("cafe ")
        } else {
            name
        };
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap().join(folder);
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        assert_eq!(repository_root(&repo).unwrap(), Some(repo));
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let out = test_support::git_command()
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

    /// origin itself answers, not this clone's tracking refs: a branch origin
    /// has counts even though it was never fetched, a local-only branch does
    /// not, and an origin that cannot be reached is an error, never a "no".
    fn origin_read_of(origin: Option<&str>) -> OriginRead {
        let dir = tempfile::tempdir().expect("tempdir");
        let git = |args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?} failed");
        };
        git(&["init"]);
        if let Some(origin) = origin {
            git(&["remote", "add", "origin", origin]);
        }
        origin_repository(dir.path())
    }

    #[test]
    fn origin_repository_says_why_it_found_nothing() {
        assert_eq!(
            origin_read_of(Some("git@forge.invalid:acme/infra.git")),
            OriginRead::Found(GitHubRemote {
                host: "forge.invalid".to_string(),
                owner_repo: "acme/infra".to_string(),
            })
        );
        assert_eq!(origin_read_of(None), OriginRead::NoOrigin);
        assert!(matches!(
            origin_read_of(Some("https://forge.invalid/group/sub/repo.git")),
            OriginRead::Unreadable(why) if why.contains("exactly owner/repo")
        ));
        let not_a_repository = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            origin_repository(not_a_repository.path()),
            OriginRead::Unreadable(why) if why.contains("git remote get-url origin failed")
        ));
    }

    #[test]
    fn origin_has_branch_asks_origin_itself() {
        let bare = tempfile::tempdir().unwrap();
        run_git(bare.path(), &["init", "-q", "--bare", "-b", "main"]);
        let repo = tempfile::tempdir().unwrap();
        run_git(repo.path(), &["init", "-q", "-b", "main"]);
        run_git(repo.path(), &["config", "user.name", "t"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        run_git(
            repo.path(),
            &["commit", "-q", "--allow-empty", "-m", "init"],
        );
        run_git(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        run_git(repo.path(), &["push", "-q", "origin", "main"]);
        run_git(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );
        run_git(repo.path(), &["branch", "feature"]);

        assert!(
            origin_has_branch(repo.path(), "main", TEST_NETWORK_TIMEOUT, StartedBy::User).unwrap(),
            "exit 0: origin has it, fetched or not"
        );
        assert!(
            !origin_has_branch(
                repo.path(),
                "feature",
                TEST_NETWORK_TIMEOUT,
                StartedBy::User
            )
            .unwrap(),
            "exit 2: origin answered and has no such branch"
        );

        run_git(
            repo.path(),
            &["remote", "set-url", "origin", "/nonexistent/dux-origin.git"],
        );
        assert!(
            origin_has_branch(repo.path(), "main", TEST_NETWORK_TIMEOUT, StartedBy::User).is_err(),
            "an origin that cannot be asked is not a no"
        );
    }

    fn commit_all(cwd: &Path, message: &str) {
        run_git(cwd, &["add", "-A"]);
        run_git(cwd, &["commit", "-m", message]);
    }

    /// MEASURED on git 2.55: `git commit` with nothing staged writes its whole
    /// explanation to STDOUT and leaves stderr EMPTY, exiting 1. An
    /// stderr-only capture therefore produced the error "git commit failed: "
    /// with no reason in it whatsoever.
    #[test]
    fn commit_failure_carries_a_reason_git_wrote_only_to_stdout() {
        let repo = init_test_repo();
        // Call `commit` directly: the web route's preflight would normally
        // catch this case, but the capture must not depend on that.
        let err = commit(repo.path(), "a message").expect_err("nothing is staged");
        let text = format!("{err:#}");
        assert!(
            text.contains("nothing to commit"),
            "git wrote the reason to stdout and it must survive, got: {text}"
        );
    }

    /// A rejecting hook's report must reach the user. It arrives on stderr,
    /// because git redirects a hook's stdout onto its own stderr (measured on
    /// git 2.55), so this pins the hook path independently of which stream it
    /// happens to travel on.
    #[test]
    fn commit_failure_carries_a_rejecting_hooks_report() {
        let repo = init_test_repo();
        let hooks = repo.path().join(".git").join("hooks");
        fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        fs::write(
            &hook,
            "#!/bin/sh\necho 'trailing-whitespace....Failed'\nexit 1\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(repo.path().join("f.txt"), "x\n").unwrap();
        run_git(repo.path(), &["add", "f.txt"]);

        let err = commit(repo.path(), "a message").expect_err("the hook must reject the commit");
        let text = format!("{err:#}");
        assert!(
            text.contains("trailing-whitespace....Failed"),
            "the hook's report must reach the user, got: {text}"
        );
    }

    /// A repository with a staged file and a `pre-commit` hook that counts its
    /// runs into `.git/hook-runs`.
    fn repo_with_a_counting_hook() -> tempfile::TempDir {
        let repo = init_test_repo();
        let hook = repo.path().join(".git/hooks/pre-commit");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho run >> .git/hook-runs\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(repo.path().join("f.txt"), "x\n").unwrap();
        run_git(repo.path(), &["add", "f.txt"]);
        repo
    }

    fn hook_runs(repo: &Path) -> usize {
        fs::read_to_string(repo.join(".git/hook-runs")).map_or(0, |runs| runs.lines().count())
    }

    /// Another program's index lock that goes within the wait is waited out:
    /// the commit runs once, after it, and succeeds.
    #[test]
    fn a_commit_waits_for_another_programs_index_lock_to_go() {
        let repo = repo_with_a_counting_hook();
        let lock = repo.path().join(".git/index.lock");
        fs::write(&lock, "").unwrap();
        let held = lock.clone();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            fs::remove_file(held).unwrap();
        });

        commit(repo.path(), "after the lock").expect("the commit ran once the lock went");
        release.join().unwrap();

        assert_eq!(hook_runs(repo.path()), 1);
    }

    /// A lock still held past the wait: git runs once, refuses, and the
    /// refusal says why in dux's words. Nothing runs twice.
    #[test]
    fn a_commit_refused_by_a_held_index_lock_says_why_and_runs_once() {
        let repo = repo_with_a_counting_hook();
        fs::write(repo.path().join(".git/index.lock"), "").unwrap();

        let err = commit(repo.path(), "under the lock").expect_err("the lock is held");

        let text = format!("{err:#}");
        assert!(err.downcast_ref::<IndexLocked>().is_some(), "{text}");
        assert!(
            text.ends_with(
                "Another git program, such as the agent, a terminal or an editor, is using this \
                 worktree right now. Wait for it to finish, then try again."
            ),
            "{text}"
        );
        assert!(hook_runs(repo.path()) <= 1);
    }

    /// The same wait and the same refusal for a stage, which stages nothing
    /// while the lock is held and the file once it has gone.
    #[test]
    fn a_stage_waits_for_another_programs_index_lock_and_says_why_when_it_stays() {
        let repo = init_test_repo();
        fs::write(repo.path().join("new.txt"), "x\n").unwrap();
        let lock = repo.path().join(".git/index.lock");
        fs::write(&lock, "").unwrap();

        let err = stage_files(repo.path(), &["new.txt".to_string()]).expect_err("held");
        assert!(
            format!("{err:#}").contains("is using this worktree right now. Wait for it to finish"),
            "{err:#}"
        );
        fs::remove_file(&lock).unwrap();
        let (staged, _) = changed_files_for_display(repo.path()).unwrap();
        assert!(staged.is_empty(), "nothing was staged under the lock");

        fs::write(&lock, "").unwrap();
        let held = lock.clone();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            fs::remove_file(held).unwrap();
        });
        stage_files(repo.path(), &["new.txt".to_string()]).expect("staged once it went");
        release.join().unwrap();
        let (staged, _) = changed_files_for_display(repo.path()).unwrap();
        assert_eq!(staged.len(), 1);
    }

    /// A lock older than a minute is more likely a crash's leftover: the
    /// refusal names the lock and says it may be removed by hand.
    #[test]
    fn a_refusal_by_an_old_index_lock_says_it_may_be_left_over() {
        let repo = repo_with_a_counting_hook();
        let lock = repo.path().join(".git/index.lock");
        let file = fs::File::create(&lock).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
            .unwrap();

        let err = commit(repo.path(), "under an old lock").expect_err("the lock is held");

        let text = format!("{err:#}");
        assert!(
            text.contains(
                "The lock file has been there for over a minute, so it may be left over from a git \
                 program that crashed. If nothing is using git in this worktree, delete \
                 ./.git/index.lock and try again."
            ),
            "{text}"
        );
    }

    /// git names the lock by its resolved path, so a worktree reached through
    /// a symlink must still read as `./` in the note.
    #[test]
    fn a_leftover_lock_reads_as_inside_a_worktree_reached_through_a_symlink() {
        let repo = repo_with_a_counting_hook();
        let links = tempfile::tempdir().unwrap();
        let linked = links.path().join("linked");
        symlink(repo.path(), &linked).unwrap();
        let file = fs::File::create(repo.path().join(".git/index.lock")).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
            .unwrap();

        let err = commit(&linked, "under an old lock").expect_err("the lock is held");

        let text = format!("{err:#}");
        assert!(
            text.contains("delete ./.git/index.lock and try again."),
            "{text}"
        );
    }

    /// A tracked file whose time moved and whose content did not: `git status`
    /// would write refreshed times back to the index, which is what takes the
    /// lock.
    fn repo_with_a_touched_file() -> tempfile::TempDir {
        let repo = init_test_repo();
        fs::write(repo.path().join("touched.txt"), "same\n").unwrap();
        commit_all(repo.path(), "touched");
        let file = fs::File::options()
            .write(true)
            .open(repo.path().join("touched.txt"))
            .unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        repo
    }

    /// The listing counts the unstaged lines exactly as `git diff` counts them,
    /// under configuration that changes what `git diff` counts, and writes
    /// nothing to the index doing it.
    #[test]
    fn the_listing_counts_what_git_diff_counts() {
        let repo = repo_with_a_touched_file();
        let root = repo.path();
        run_git(root, &["config", "diff.algorithm", "histogram"]);
        run_git(root, &["config", "diff.renames", "copies"]);
        // An edit myers and histogram count differently (2/2 against 3/3).
        let before = "b\n{\na\n{\n}\nx\nx\nb\nx\n{\n{\n}\n";
        let after = "x\nb\n{\n{\n}\nx\nx\nb\n{\n{\nx\n}\n";
        fs::write(root.join("algo.txt"), before).unwrap();
        fs::write(root.join("moved.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(root.join("gone.txt"), "a\nb\nc\nd\n").unwrap();
        commit_all(root, "base");
        fs::write(root.join("algo.txt"), after).unwrap();
        // An edited rename, staged.
        run_git(root, &["mv", "moved.txt", "renamed.txt"]);
        fs::write(root.join("renamed.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        // A file moved and added with intent-to-add, which rename detection pairs.
        fs::rename(root.join("gone.txt"), root.join("came.txt")).unwrap();
        run_git(root, &["add", "-N", "came.txt"]);
        // A folder staged whole, and one left untracked.
        fs::create_dir_all(root.join("staged/dir")).unwrap();
        fs::write(root.join("staged/dir/a.txt"), "a\n").unwrap();
        run_git(root, &["add", "staged"]);
        fs::create_dir_all(root.join("loose")).unwrap();
        fs::write(root.join("loose/b.txt"), "b\nb\n").unwrap();
        let index = root.join(".git/index");
        let index_before = fs::read(&index).unwrap();

        let (staged, unstaged) = changed_files_for_display(root).unwrap();
        assert_eq!(
            fs::read(&index).unwrap(),
            index_before,
            "the read wrote the index"
        );

        // What git counts for one side, summed under the folder row that folds
        // its files; a path with no row of its own keeps its own key, so a row
        // the listing dropped is missing from its side.
        let counted_by_git = |args: &[&str], rows: &[ChangedFile]| {
            let raw = test_support::git_command()
                .args(args)
                .current_dir(root)
                .output()
                .unwrap()
                .stdout;
            let mut sums: std::collections::BTreeMap<String, (usize, usize)> =
                std::collections::BTreeMap::default();
            for (path, stat) in parse_numstat(&raw) {
                let key = rows
                    .iter()
                    .find(|row| {
                        row.path == path
                            || (matches!(row.kind, crate::model::ChangedFileKind::Directory(_))
                                && path.starts_with(&format!("{}/", row.path)))
                    })
                    .map_or(path, |row| row.path.clone());
                let (additions, deletions) = match stat {
                    DiffStat::Text(additions, deletions) => (additions, deletions),
                    DiffStat::Binary => (0, 0),
                };
                let sum = sums.entry(key).or_default();
                *sum = (sum.0 + additions, sum.1 + deletions);
            }
            sums
        };
        let listed = |rows: &[ChangedFile]| {
            rows.iter()
                .filter(|row| row.status != "?")
                .map(|row| (row.path.clone(), (row.additions, row.deletions)))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(
            listed(&unstaged),
            counted_by_git(&["diff", "--numstat", "-z"], &unstaged),
            "the unstaged rows"
        );
        assert_eq!(
            listed(&staged),
            counted_by_git(&["diff", "--cached", "--numstat", "-z"], &staged),
            "the staged rows"
        );
        assert!(
            staged
                .iter()
                .any(|row| row.path == "renamed.txt"
                    && row.renamed_from.as_deref() == Some("moved.txt")),
            "the staged rename: {staged:?}"
        );
        assert_eq!(
            listed(&unstaged).get("algo.txt"),
            Some(&(3, 3)),
            "the configured algorithm counted"
        );
    }

    /// The commit helper fails the test when its reader dies on the first read,
    /// where it once waited for the first read forever.
    #[test]
    #[should_panic(expected = "ended before its first read completed")]
    fn the_commit_helper_stops_waiting_for_a_reader_that_died() {
        let repo = repo_with_a_touched_file();
        test_support::commits_refused_while_reading(repo.path(), "touched.txt", 1, || {
            panic!("the first read fails");
        });
    }

    /// On a branch with no commit yet, too.
    #[test]
    fn the_listing_reads_an_unborn_branch() {
        let dir = tempfile::tempdir().unwrap();
        run_git(dir.path(), &["init", "-q", "-b", "main"]);
        fs::write(dir.path().join("first.txt"), "1\n2\n").unwrap();
        run_git(dir.path(), &["add", "first.txt"]);
        fs::write(dir.path().join("first.txt"), "1\n2\n3\n").unwrap();

        let listed = changed_files_for_display(dir.path()).unwrap();

        let counts: Vec<_> = listed
            .1
            .iter()
            .map(|f| (f.path.clone(), f.additions, f.deletions))
            .collect();
        assert_eq!(counts, vec![("first.txt".to_string(), 1, 0)]);
    }

    /// A repository whose `git status` never finishes: its fsmonitor hook
    /// takes the index lock, as an outside program would, and sleeps.
    fn repo_whose_status_hangs() -> tempfile::TempDir {
        let repo = init_test_repo();
        let hook = repo.path().join(".git/fsmonitor-hang");
        fs::write(
            &hook,
            "#!/bin/sh\ntrap '' TERM\ntouch \"$PWD/.git/index.lock\"\nsleep 30\n",
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        run_git(
            repo.path(),
            &["config", "core.fsmonitor", hook.to_str().unwrap()],
        );
        repo
    }

    fn stopped_at_a_short_deadline<T: std::fmt::Debug>(read: impl FnOnce() -> Result<T>) -> String {
        let started = std::time::Instant::now();
        let err = listing_child::with_limits(
            std::time::Duration::from_millis(200),
            std::time::Duration::from_millis(200),
            read,
        )
        .expect_err("the listing was stopped");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        format!("{err:#}")
    }

    /// A listing for the changes list whose `git status` never finishes is
    /// stopped at its deadline and fails, saying the list was not updated. The
    /// lock the hook left is under a minute old, which may be the stopped git's
    /// own, so nothing is said about it.
    #[test]
    fn a_display_listing_past_its_deadline_says_the_list_was_not_updated() {
        let repo = repo_whose_status_hangs();

        let text = stopped_at_a_short_deadline(|| changed_files_for_display(repo.path()));

        assert!(text.starts_with("git status ran for "), "{text}");
        assert!(
            text.ends_with(
                " seconds without finishing, so dux stopped it and the list of changed files \
                 wasn't updated. dux tries again on its next check."
            ),
            "{text}"
        );
    }

    /// The listing a change runs before it acts says the change was not made.
    #[test]
    fn a_decision_listing_past_its_deadline_says_nothing_was_changed() {
        let repo = repo_whose_status_hangs();

        let text = stopped_at_a_short_deadline(|| changed_files_for_decisions(repo.path()));

        assert!(text.starts_with("git status ran for "), "{text}");
        assert!(
            text.ends_with(
                " seconds without finishing, so dux stopped it before making the change, and \
                 nothing was changed. Try again."
            ),
            "{text}"
        );
    }

    /// A folder expansion says only that it was stopped, even when it lists the
    /// whole worktree on a cold cache: nothing fetches the folder again by
    /// itself, and no change was waiting on it.
    #[test]
    fn a_folder_expansion_past_its_deadline_says_only_that_it_was_stopped() {
        let repo = repo_whose_status_hangs();

        let text = stopped_at_a_short_deadline(|| {
            as_folder_read(|| changed_files_for_display(repo.path()))
        });

        assert!(text.starts_with("git status ran for "), "{text}");
        assert!(
            text.ends_with(" seconds without finishing, so dux stopped it."),
            "{text}"
        );
    }

    /// The worktree path is stripped from user-facing git text: on the web the
    /// reader may be on a different machine, where the server's layout is
    /// noise. The REASON must survive the stripping.
    #[test]
    fn redact_worktree_path_removes_the_prefix_and_keeps_the_reason() {
        let wt = Path::new("/home/someone/.config/dux/worktrees/proj/agent");
        let text = "error: '/home/someone/.config/dux/worktrees/proj/agent/src/a.rs' is unmerged";
        let out = redact_worktree_path(text, wt);
        assert_eq!(out, "error: './src/a.rs' is unmerged");
        assert!(!out.contains("/home/someone"));
    }

    /// A SIBLING worktree's path must not be half-eaten. Agent worktrees are
    /// literally siblings under one project root, so `.../proj/agent` and
    /// `.../proj/agent-2` coexist by construction, and a plain substring
    /// replacement rendered a mention of the second one as `./-2/f.rs`: not a
    /// hidden path but a WRONG path, which is worse, because the reader has no
    /// way to tell it apart from a real one.
    #[test]
    fn redact_worktree_path_leaves_a_sibling_worktree_whole() {
        let wt = Path::new("/home/someone/.config/dux/worktrees/proj/agent");
        let text = "error: '/home/someone/.config/dux/worktrees/proj/agent-2/f.rs' is unmerged";
        let out = redact_worktree_path(text, wt);
        assert!(
            !out.contains("./-2/"),
            "a sibling worktree must not be mangled into a path that does not exist: {out}"
        );
        assert_eq!(out, text, "a different worktree is not this one's to strip");
    }

    /// The same defect with a SPACE in the sibling's name, which is why the
    /// boundary cannot be widened to "whatever usually ends a path in prose".
    /// A space is a legal filename character, so treating it as a boundary
    /// would render this as `./2/f.rs`.
    #[test]
    fn redact_worktree_path_leaves_a_sibling_worktree_with_a_space_whole() {
        let wt = Path::new("/wt/proj/agent");
        let text = "error: '/wt/proj/agent 2/f.rs' is unmerged";
        assert_eq!(redact_worktree_path(text, wt), text);
    }

    /// The boundary is a path SEPARATOR or the end of the path, so the worktree
    /// mentioned bare (the common `cd`-into-it or hook-cwd shape) still
    /// collapses to `.`.
    #[test]
    fn redact_worktree_path_strips_the_worktree_mentioned_on_its_own() {
        let wt = Path::new("/home/someone/.config/dux/worktrees/proj/agent");
        let out = redact_worktree_path(
            "fatal: cannot run in /home/someone/.config/dux/worktrees/proj/agent",
            wt,
        );
        assert_eq!(out, "fatal: cannot run in .");
    }

    /// git's own shape for a worktree that has gone missing names the server's
    /// path QUOTED and followed by nothing path-like, so the closing quote has
    /// to count as a boundary or the whole message is a server path. Found by
    /// `discard_strips_the_server_path_from_a_classify_refusal` in `dux-web`,
    /// not by reasoning.
    #[test]
    fn redact_worktree_path_strips_a_quoted_worktree() {
        let wt = Path::new("/home/someone/.config/dux/worktrees/proj/agent");
        let out = redact_worktree_path(
            "git status failed: fatal: cannot change to \
             '/home/someone/.config/dux/worktrees/proj/agent': No such file or directory",
            wt,
        );
        assert_eq!(
            out,
            "git status failed: fatal: cannot change to '.': No such file or directory"
        );
        assert!(!out.contains("/home/someone"));
    }

    /// The quote closes the path only for the quote that OPENED it, so a
    /// double-quoted mention works the same way and a stray apostrophe after an
    /// unquoted path is not mistaken for a terminator.
    #[test]
    fn redact_worktree_path_honours_the_quote_that_opened_the_path() {
        let wt = Path::new("/wt/agent");
        assert_eq!(
            redact_worktree_path("cannot change to \"/wt/agent\": gone", wt),
            "cannot change to \".\": gone"
        );
        assert_eq!(
            redact_worktree_path("cannot change to /wt/agent's parent", wt),
            "cannot change to /wt/agent's parent"
        );
    }

    /// A match has to START a path as well as end one: the worktree's path
    /// found inside a longer one is a different path, and shortening it from
    /// the middle invents one that does not exist.
    #[test]
    fn redact_worktree_path_leaves_a_path_that_merely_ends_with_the_worktree_whole() {
        let text = "error: '/private/var/x/a' is unmerged";
        assert_eq!(redact_worktree_path(text, Path::new("/var/x")), text);
    }

    /// A trailing separator on the worktree path must not change the answer,
    /// and must not leave a doubled slash behind.
    #[test]
    fn redact_worktree_path_ignores_a_trailing_separator_on_the_worktree() {
        let text = "error: '/wt/proj/agent/src/a.rs' is unmerged";
        assert_eq!(
            redact_worktree_path(text, Path::new("/wt/proj/agent/")),
            "error: './src/a.rs' is unmerged"
        );
    }

    /// Every occurrence, not just the first: git names two paths in a rename
    /// diagnostic routinely.
    #[test]
    fn redact_worktree_path_replaces_every_occurrence() {
        let wt = Path::new("/wt/agent");
        let out = redact_worktree_path("from /wt/agent/a.rs to /wt/agent/b.rs", wt);
        assert_eq!(out, "from ./a.rs to ./b.rs");
    }

    /// A degenerate worktree path must not turn the message into punctuation
    /// soup by replacing every slash in it.
    #[test]
    fn redact_worktree_path_leaves_text_alone_for_a_root_or_empty_worktree() {
        let text = "error: /a/b/c is unmerged";
        assert_eq!(redact_worktree_path(text, Path::new("/")), text);
        assert_eq!(redact_worktree_path(text, Path::new("")), text);
    }

    #[test]
    fn commit_preflight_matrix_empty_message_then_nothing_staged_then_ready() {
        let repo = init_test_repo();
        let wt = repo.path();

        // Empty (or whitespace-only) message is refused first, before any git IO
        // decision about staging.
        assert_eq!(
            commit_preflight(wt, "   "),
            CommitPreflight::EmptyMessage,
            "a whitespace-only message must be refused as empty",
        );

        assert_eq!(
            commit_preflight(wt, "real message"),
            CommitPreflight::NothingStaged,
            "a clean worktree has nothing to commit",
        );

        fs::write(wt.join("a.txt"), "hello\n").unwrap();
        run_git(wt, &["add", "a.txt"]);
        assert_eq!(
            commit_preflight(wt, "real message"),
            CommitPreflight::Ready,
            "a staged change with a real message is ready to commit",
        );
    }

    #[test]
    fn discard_classify_reflects_live_status_as_the_worktree_changes() {
        // The classification must track the CURRENT git status, transitioning as
        // the same path moves between untracked, staged, tracked-and-modified, and
        // clean. This is the property the discard confirm relies on: it re-reads
        // this at action time rather than trusting an earlier snapshot.
        let repo = init_test_repo();
        let wt = repo.path();

        fs::write(wt.join("ghost.txt"), "ghost\n").unwrap();
        assert!(
            discard_classify(wt, "ghost.txt").unwrap(),
            "a brand-new untracked file must classify as untracked",
        );

        run_git(wt, &["add", "ghost.txt"]);
        let staged_err = discard_classify(wt, "ghost.txt").unwrap_err().to_string();
        assert!(
            staged_err.contains("Unstage the file first"),
            "a staged file must be refused, got: {staged_err}",
        );

        fs::write(wt.join("tracked.txt"), "one\n").unwrap();
        commit_all(wt, "add tracked");
        fs::write(wt.join("tracked.txt"), "two\n").unwrap();
        assert!(
            !discard_classify(wt, "tracked.txt").unwrap(),
            "a modified tracked file must classify as tracked, not untracked",
        );

        commit_all(wt, "commit tracked change");
        let clean_err = discard_classify(wt, "tracked.txt").unwrap_err().to_string();
        assert!(
            clean_err.contains("No unstaged changes to discard"),
            "a clean tracked file must report nothing to discard, got: {clean_err}",
        );
    }

    /// Every name here is ordinary to a filesystem and a pathspec to git.
    /// MEASURED on git 2.55: with `--` alone, `git add -- ':!magic.txt'` stages
    /// every OTHER changed file and `git add -- 'a*b.txt'` also stages
    /// `ab.txt`, both exiting 0. `--literal-pathspecs` is what makes a name a
    /// name.
    fn write_option_looking_files(wt: &Path) -> Vec<&'static str> {
        let odd = vec!["-lead.txt", ":!magic.txt", "a*b.txt"];
        for name in odd.iter().chain(["ab.txt", "bystander.txt"].iter()) {
            fs::write(wt.join(name), "one\n").unwrap();
        }
        commit_all(wt, "add option-looking names");
        for name in odd.iter().chain(["ab.txt", "bystander.txt"].iter()) {
            fs::write(wt.join(name), "two\n").unwrap();
        }
        odd
    }

    fn staged_paths(wt: &Path) -> Vec<String> {
        let (staged, _) = changed_files_for_display(wt).unwrap();
        let mut paths: Vec<String> = staged.into_iter().map(|f| f.path).collect();
        paths.sort();
        paths
    }

    #[test]
    fn stage_files_and_unstage_files_read_option_looking_names_literally() {
        let repo = init_test_repo();
        let wt = repo.path();
        let odd = write_option_looking_files(wt);
        let paths: Vec<String> = odd.iter().map(std::string::ToString::to_string).collect();

        stage_files(wt, &paths).unwrap();
        let mut want = paths.clone();
        want.sort();
        assert_eq!(
            staged_paths(wt),
            want,
            "only the named files may be staged: a glob or exclude pathspec would \
             sweep in ab.txt or bystander.txt",
        );

        unstage_files(wt, &paths).unwrap();
        assert!(
            staged_paths(wt).is_empty(),
            "the same names must unstage, and nothing else may be left staged",
        );
    }

    #[test]
    fn stage_file_and_unstage_file_read_an_option_looking_name_literally() {
        let repo = init_test_repo();
        let wt = repo.path();
        write_option_looking_files(wt);

        stage_file(wt, "a*b.txt").unwrap();
        assert_eq!(
            staged_paths(wt),
            vec!["a*b.txt".to_string()],
            "a single glob-looking name must stage itself alone, not ab.txt too",
        );

        stage_file(wt, "ab.txt").unwrap();
        unstage_file(wt, "a*b.txt").unwrap();
        assert_eq!(
            staged_paths(wt),
            vec!["ab.txt".to_string()],
            "unstaging a glob-looking name must leave its lookalike staged",
        );
    }

    /// A folder that took a tracked file's place is never restored over:
    /// `git checkout` would delete it recursively. The refusal says so and
    /// nothing is deleted.
    #[test]
    fn a_restore_is_refused_when_a_folder_took_the_files_place() {
        let repo = init_test_repo();
        let wt = repo.path();
        fs::write(wt.join("README.md"), "readme\n").unwrap();
        let git = worktree_git(wt);
        git(&["add", "README.md"]);
        git(&["commit", "-q", "-m", "readme"]);
        fs::remove_file(wt.join("README.md")).unwrap();
        fs::create_dir_all(wt.join("README.md")).unwrap();
        fs::write(wt.join("README.md").join("keep.txt"), "mine\n").unwrap();
        let refused = discard_file(wt, "README.md", crate::git::FileTracking::Tracked).unwrap_err();
        assert!(refused.downcast_ref::<Refusal>().is_some(), "{refused}");
        assert!(refused.to_string().contains("is now a folder"), "{refused}");
        assert!(
            wt.join("README.md").join("keep.txt").exists(),
            "nothing was deleted"
        );
    }

    /// A link that took a tracked file's place is restored over as before:
    /// git removes the link and leaves its target where it is.
    #[test]
    fn a_restore_over_a_link_removes_only_the_link() {
        let repo = init_test_repo();
        let wt = repo.path();
        fs::write(wt.join("README.md"), "readme\n").unwrap();
        let git = worktree_git(wt);
        git(&["add", "README.md"]);
        git(&["commit", "-q", "-m", "readme"]);
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("keep.txt"), "mine\n").unwrap();
        fs::remove_file(wt.join("README.md")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), wt.join("README.md")).unwrap();
        discard_file(wt, "README.md", crate::git::FileTracking::Tracked).unwrap();
        assert!(
            fs::symlink_metadata(wt.join("README.md"))
                .unwrap()
                .is_file(),
            "the file is back"
        );
        assert!(
            elsewhere.path().join("keep.txt").exists(),
            "the link's target stays"
        );
    }

    /// A file whose folder is gone is no longer there, and nothing was deleted:
    /// the escape sentence is for a path that really resolves outside.
    #[test]
    fn discarding_a_file_whose_folder_is_gone_says_it_is_no_longer_there() {
        let repo = init_test_repo();
        let wt = repo.path();
        fs::create_dir(wt.join("gone")).unwrap();
        fs::write(wt.join("gone").join("scratch.txt"), "work\n").unwrap();
        fs::remove_dir_all(wt.join("gone")).unwrap();

        let refused = discard_file(wt, "gone/scratch.txt", crate::git::FileTracking::Untracked)
            .expect_err("the folder is gone, so there is nothing to delete");
        let refusal = refused
            .downcast_ref::<Refusal>()
            .expect("a refusal, not a failure");
        assert_eq!(refusal.kind(), RefusalKind::Changed, "{refused}");
        let message = refused.to_string();
        assert!(message.contains("no longer there"), "{message}");
        assert!(message.contains("Nothing was deleted"), "{message}");
        assert!(
            !message.contains("resolves outside"),
            "the folder is gone, not outside the worktree: {message}"
        );
        assert!(
            matches!(
                refusal.as_prose().segments(),
                [_, crate::prose::ProseSegment::Name { .. }, ..]
            ),
            "the file is named as a chip: {:?}",
            refusal.as_prose().segments()
        );
    }

    #[test]
    fn discard_file_reads_an_option_looking_name_literally() {
        let repo = init_test_repo();
        let wt = repo.path();
        write_option_looking_files(wt);

        discard_file(wt, "a*b.txt", crate::git::FileTracking::Tracked).unwrap();

        assert_eq!(
            fs::read_to_string(wt.join("a*b.txt")).unwrap(),
            "one\n",
            "the named file must be restored from HEAD",
        );
        assert_eq!(
            fs::read_to_string(wt.join("ab.txt")).unwrap(),
            "two\n",
            "a destructive restore must not reach a file the glob would match",
        );
    }

    /// MEASURED on git 2.55: `git reset HEAD` with an empty pathspec list
    /// unstages the WHOLE index and exits 0, so an empty slice cannot be passed
    /// through to git.
    #[test]
    fn stage_files_and_unstage_files_refuse_an_empty_slice() {
        let repo = init_test_repo();
        let wt = repo.path();
        fs::write(wt.join("a.txt"), "one\n").unwrap();
        run_git(wt, &["add", "a.txt"]);

        assert!(
            stage_files(wt, &[]).is_err(),
            "an empty stage batch must be refused",
        );
        assert!(
            unstage_files(wt, &[]).is_err(),
            "an empty unstage batch must be refused",
        );
        assert_eq!(
            staged_paths(wt),
            vec!["a.txt".to_string()],
            "a refused empty batch must leave the index exactly as it was",
        );
    }

    #[test]
    fn create_worktree_from_start_point_uses_explicit_head_commit() {
        let repo = init_test_repo();
        let source = add_worktree(repo.path(), "source-head");
        fs::write(source.join("fork.txt"), "from source branch\n").unwrap();
        commit_all(&source, "source commit");
        let source_head = head_commit(&source).unwrap();

        let worktrees_root = repo.path().join("forks");
        let (_branch_name, forked) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "demo",
            Some(&source_head),
            None,
        )
        .unwrap();

        assert_eq!(head_commit(&forked).unwrap(), source_head);
        assert_eq!(
            fs::read_to_string(forked.join("fork.txt")).unwrap(),
            "from source branch\n"
        );
    }

    // ── copy_uncommitted_changes tests ───────────────────────────
    //
    // The copy is driven by `git status --porcelain=v1 -z --untracked-files=all`
    // in the source; each test names the bug it catches.

    /// Two sibling worktrees of the same test repo, at the same HEAD commit.
    fn copy_test_worktrees(repo: &Path) -> (PathBuf, PathBuf) {
        let source = add_worktree(repo, "copy-source");
        let destination = add_worktree(repo, "copy-destination");
        (source, destination)
    }

    /// The core rule: files matched by .gitignore never travel.
    #[test]
    fn copy_excludes_gitignored_files() {
        let repo = init_test_repo();
        fs::write(repo.path().join(".gitignore"), "*.log\n").unwrap();
        fs::write(repo.path().join("tracked.txt"), "original\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::write(source.join("tracked.txt"), "modified\n").unwrap();
        fs::write(source.join("note.txt"), "untracked\n").unwrap();
        fs::write(source.join("junk.log"), "ignored\n").unwrap();

        let summary = copy_uncommitted_changes(&source, &destination).unwrap();

        assert_eq!(
            fs::read_to_string(destination.join("tracked.txt")).unwrap(),
            "modified\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("note.txt")).unwrap(),
            "untracked\n"
        );
        assert!(!destination.join("junk.log").exists());
        assert_eq!(summary.copied, 2);
        assert_eq!(summary.skipped_paths, Vec::<String>::new());
    }

    /// Catches routing `?? dir/` through a bulk directory copy (which would
    /// drag ignored files along) and the missing-destination-parent case.
    #[test]
    fn copy_expands_untracked_dirs_and_still_excludes_ignored_files_inside_them() {
        let repo = init_test_repo();
        fs::write(repo.path().join(".gitignore"), "*.log\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::create_dir_all(source.join("newdir").join("nested")).unwrap();
        fs::write(source.join("newdir").join("keep.txt"), "keep\n").unwrap();
        fs::write(
            source.join("newdir").join("nested").join("deep.txt"),
            "deep\n",
        )
        .unwrap();
        fs::write(source.join("newdir").join("junk.log"), "ignored\n").unwrap();

        copy_uncommitted_changes(&source, &destination).unwrap();

        assert_eq!(
            fs::read_to_string(destination.join("newdir").join("keep.txt")).unwrap(),
            "keep\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("newdir").join("nested").join("deep.txt")).unwrap(),
            "deep\n"
        );
        assert!(!destination.join("newdir").join("junk.log").exists());
    }

    /// Catches the proven defect: ` D foo` + `?? foo/bar.txt` must delete the
    /// stale destination file before copying into the new directory, or the
    /// copy fails with `File exists` / leaves a stale file behind.
    #[test]
    fn copy_handles_tracked_file_replaced_by_directory() {
        let repo = init_test_repo();
        fs::write(repo.path().join("foo"), "a file\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::remove_file(source.join("foo")).unwrap();
        fs::create_dir(source.join("foo")).unwrap();
        fs::write(source.join("foo").join("bar.txt"), "inner\n").unwrap();

        copy_uncommitted_changes(&source, &destination).unwrap();

        assert!(destination.join("foo").is_dir());
        assert_eq!(
            fs::read_to_string(destination.join("foo").join("bar.txt")).unwrap(),
            "inner\n"
        );
    }

    /// `D  f` + `?? f` is one path reported twice; delete-then-copy phase
    /// ordering must land the recreated contents, not the deletion.
    #[test]
    fn copy_handles_staged_delete_with_untracked_recreate() {
        let repo = init_test_repo();
        fs::write(repo.path().join("f"), "old\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        run_git(&source, &["rm", "f"]);
        fs::write(source.join("f"), "new\n").unwrap();

        copy_uncommitted_changes(&source, &destination).unwrap();

        assert_eq!(fs::read_to_string(destination.join("f")).unwrap(), "new\n");
    }

    /// `MD`: the worktree delete (Y) wins over the staged modify (X).
    #[test]
    fn copy_applies_worktree_delete_over_staged_modify() {
        let repo = init_test_repo();
        fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::write(source.join("a.txt"), "staged edit\n").unwrap();
        run_git(&source, &["add", "a.txt"]);
        fs::remove_file(source.join("a.txt")).unwrap();

        let summary = copy_uncommitted_changes(&source, &destination).unwrap();

        assert!(!destination.join("a.txt").exists());
        assert_eq!(summary.deleted, 1);
    }

    /// Build a repo stuck mid-merge with `UD`, `DU`, and `UU` records plus a
    /// rename/rename conflict yielding a `DD` record. Returns (repo, contents
    /// currently on disk for ud.txt/du.txt/c.txt).
    fn conflicted_repo() -> (tempfile::TempDir, String, String, String) {
        let repo = init_test_repo();
        let p = repo.path();
        fs::write(p.join("ud.txt"), "base ud\n").unwrap();
        fs::write(p.join("du.txt"), "base du\n").unwrap();
        fs::write(p.join("c.txt"), "base c\n").unwrap();
        fs::write(p.join("orig.txt"), "base orig\n").unwrap();
        commit_all(p, "base");

        run_git(p, &["switch", "-c", "theirs"]);
        run_git(p, &["rm", "ud.txt"]);
        fs::write(p.join("du.txt"), "theirs du\n").unwrap();
        fs::write(p.join("c.txt"), "theirs c\n").unwrap();
        run_git(p, &["mv", "orig.txt", "theirs.txt"]);
        commit_all(p, "theirs side");

        run_git(p, &["switch", "main"]);
        fs::write(p.join("ud.txt"), "my local edit\n").unwrap();
        run_git(p, &["rm", "du.txt"]);
        fs::write(p.join("c.txt"), "ours c\n").unwrap();
        run_git(p, &["mv", "orig.txt", "ours.txt"]);
        commit_all(p, "ours side");

        let merge = test_support::git_command()
            .args(["merge", "theirs"])
            .current_dir(p)
            .output()
            .unwrap();
        assert!(!merge.status.success(), "the merge must conflict");

        let ud = fs::read_to_string(p.join("ud.txt")).unwrap();
        let du = fs::read_to_string(p.join("du.txt")).unwrap();
        let c = fs::read_to_string(p.join("c.txt")).unwrap();
        (repo, ud, du, c)
    }

    /// Catches any code-based classification of unmerged records: both `UD`
    /// and `DU` leave a file on disk (with different contents), so the copy
    /// must be decided by source disk state, never by the status code.
    #[test]
    fn copy_keeps_on_disk_files_from_modify_delete_conflicts() {
        let (repo, ud, du, c) = conflicted_repo();
        assert_eq!(ud, "my local edit\n");
        assert_eq!(du, "theirs du\n");

        let destination = tempfile::tempdir().unwrap();
        fs::write(destination.path().join("ud.txt"), "stale\n").unwrap();
        fs::write(destination.path().join("du.txt"), "stale\n").unwrap();
        fs::write(destination.path().join("c.txt"), "stale\n").unwrap();

        copy_uncommitted_changes(repo.path(), destination.path()).unwrap();

        assert_eq!(
            fs::read_to_string(destination.path().join("ud.txt")).unwrap(),
            ud
        );
        assert_eq!(
            fs::read_to_string(destination.path().join("du.txt")).unwrap(),
            du
        );
        assert_eq!(
            fs::read_to_string(destination.path().join("c.txt")).unwrap(),
            c
        );
    }

    /// The disk-state rule's delete branch: a `DD` record (rename/rename
    /// conflict on the original path) is absent on disk, so it is deleted
    /// at the destination.
    #[test]
    fn copy_deletes_both_deleted_conflict_paths() {
        let (repo, _, _, _) = conflicted_repo();
        assert!(!repo.path().join("orig.txt").exists());

        let destination = tempfile::tempdir().unwrap();
        fs::write(destination.path().join("orig.txt"), "stale\n").unwrap();

        copy_uncommitted_changes(repo.path(), destination.path()).unwrap();

        assert!(!destination.path().join("orig.txt").exists());
        // The rename/rename sides are on disk and travel.
        assert_eq!(
            fs::read_to_string(destination.path().join("ours.txt")).unwrap(),
            "base orig\n"
        );
        assert_eq!(
            fs::read_to_string(destination.path().join("theirs.txt")).unwrap(),
            "base orig\n"
        );
    }

    /// Kills two-path `R`/`C` parse corruption: hostile rename/copy detection
    /// config in the source repo must not corrupt the record stream.
    #[test]
    fn copy_is_immune_to_rename_and_copy_detection_config() {
        let repo = init_test_repo();
        fs::write(repo.path().join("a.txt"), "contents a\n").unwrap();
        fs::write(repo.path().join("b.txt"), "contents b\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        run_git(&source, &["config", "status.renames", "copies"]);
        run_git(&source, &["mv", "a.txt", "renamed.txt"]);
        // A staged copy: identical contents under a new name.
        fs::write(source.join("copied.txt"), "contents b\n").unwrap();
        run_git(&source, &["add", "copied.txt"]);

        copy_uncommitted_changes(&source, &destination).unwrap();

        assert!(!destination.join("a.txt").exists());
        assert_eq!(
            fs::read_to_string(destination.join("renamed.txt")).unwrap(),
            "contents a\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("copied.txt")).unwrap(),
            "contents b\n"
        );
    }

    #[test]
    fn copy_deletes_removed_tracked_files_and_prunes_empty_dirs() {
        let repo = init_test_repo();
        fs::create_dir_all(repo.path().join("dir").join("sub")).unwrap();
        fs::write(repo.path().join("dir").join("sub").join("file.txt"), "x\n").unwrap();
        fs::write(repo.path().join("dir").join("keeper.txt"), "keep\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::remove_file(source.join("dir").join("sub").join("file.txt")).unwrap();

        let summary = copy_uncommitted_changes(&source, &destination).unwrap();

        assert!(
            !destination
                .join("dir")
                .join("sub")
                .join("file.txt")
                .exists()
        );
        assert!(!destination.join("dir").join("sub").exists());
        assert_eq!(
            fs::read_to_string(destination.join("dir").join("keeper.txt")).unwrap(),
            "keep\n"
        );
        assert_eq!(summary.deleted, 1);
    }

    #[test]
    fn copy_preserves_file_modes_and_symlinks() {
        let repo = init_test_repo();
        let (source, destination) = copy_test_worktrees(repo.path());

        let secret = source.join("secret.txt");
        fs::write(&secret, "shh\n").unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(Path::new("secret.txt"), source.join("link")).unwrap();

        copy_uncommitted_changes(&source, &destination).unwrap();

        let dest_secret = fs::metadata(destination.join("secret.txt")).unwrap();
        assert_eq!(dest_secret.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::read_link(destination.join("link")).unwrap(),
            PathBuf::from("secret.txt")
        );
    }

    /// A dirty submodule surfaces as ` M smdir` (a directory on disk); the
    /// copy must skip it with a note rather than fail or bulk-copy it.
    #[test]
    fn copy_skips_dirty_submodule_without_failing() {
        let sub_origin = init_test_repo();
        fs::write(sub_origin.path().join("subfile.txt"), "sub\n").unwrap();
        commit_all(sub_origin.path(), "sub base");

        let repo = init_test_repo();
        let out = test_support::git_command()
            .args([
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                sub_origin.path().to_str().unwrap(),
                "smdir",
            ])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "submodule add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        commit_all(repo.path(), "add submodule");
        fs::write(repo.path().join("smdir").join("dirt.txt"), "dirt\n").unwrap();

        let destination = tempfile::tempdir().unwrap();
        let summary = copy_uncommitted_changes(repo.path(), destination.path()).unwrap();

        assert!(summary.skipped_paths.iter().any(|p| p.contains("smdir")));
        assert!(!destination.path().join("smdir").exists());
    }

    /// An untracked embedded git repo collapses to `?? embedded/` even under
    /// `--untracked-files=all`; it is skipped with a note. This test also
    /// guards the `--untracked-files=all` flag itself: without it ordinary
    /// untracked dirs collapse the same way and the expansion tests fail.
    #[test]
    fn copy_skips_untracked_embedded_repo_dir() {
        let repo = init_test_repo();
        let (source, destination) = copy_test_worktrees(repo.path());

        let embedded = source.join("embedded");
        fs::create_dir(&embedded).unwrap();
        run_git(&embedded, &["init"]);
        fs::write(embedded.join("inner.txt"), "inner\n").unwrap();

        let summary = copy_uncommitted_changes(&source, &destination).unwrap();

        assert!(summary.skipped_paths.iter().any(|p| p.contains("embedded")));
        assert!(!destination.join("embedded").exists());
    }

    /// A tracked file replaced by a FIFO is reported as an ordinary ` M`
    /// copy record, but opening a FIFO with no writer blocks forever. The
    /// copy must skip it with a note and still complete.
    #[test]
    fn copy_skips_tracked_file_replaced_by_fifo_without_hanging() {
        let repo = init_test_repo();
        fs::write(repo.path().join("f"), "regular\n").unwrap();
        commit_all(repo.path(), "base");
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::remove_file(source.join("f")).unwrap();
        let out = Command::new("mkfifo")
            .arg(source.join("f"))
            .output()
            .unwrap();
        assert!(out.status.success(), "mkfifo failed");

        let summary = copy_uncommitted_changes(&source, &destination).unwrap();

        assert!(summary.skipped_paths.iter().any(|p| p == "f"));
        assert_eq!(
            fs::read_to_string(destination.join("f")).unwrap(),
            "regular\n"
        );
    }

    /// Recursively snapshot every path under `root` (skipping `.git`) to its
    /// on-disk representation: file bytes, symlink target, or directory marker.
    fn snapshot_tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut snapshot = std::collections::BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() == ".git" {
                    continue;
                }
                let path = entry.path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_symlink() {
                    snapshot.insert(
                        rel,
                        fs::read_link(&path)
                            .unwrap()
                            .into_os_string()
                            .into_encoded_bytes(),
                    );
                } else if meta.is_dir() {
                    snapshot.insert(rel, b"<dir>".to_vec());
                    stack.push(path);
                } else {
                    snapshot.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        snapshot
    }

    /// Data-loss tripwire: the copy must NEVER mutate the source checkout,
    /// which holds the user's uncommitted work. Uses the richest fixture (a
    /// mid-merge tree with UD/DU/UU/DD records) and asserts the source is
    /// byte-identical afterwards.
    #[test]
    fn copy_never_mutates_the_source_checkout() {
        let (repo, _, _, _) = conflicted_repo();
        let before = snapshot_tree(repo.path());
        assert!(!before.is_empty());

        let destination = tempfile::tempdir().unwrap();
        copy_uncommitted_changes(repo.path(), destination.path()).unwrap();

        let after = snapshot_tree(repo.path());
        assert_eq!(before, after, "the source checkout must be untouched");
    }

    /// Kills line-based or quote-unaware status parsing.
    #[test]
    fn copy_handles_paths_with_spaces_quotes_and_unicode() {
        let repo = init_test_repo();
        let (source, destination) = copy_test_worktrees(repo.path());

        fs::write(source.join("my file \"quoted\".txt"), "spaces\n").unwrap();
        fs::write(source.join("日本語 ファイル.txt"), "unicode\n").unwrap();
        fs::create_dir(source.join("dir with space")).unwrap();
        fs::write(
            source.join("dir with space").join("inner file.txt"),
            "nested\n",
        )
        .unwrap();

        copy_uncommitted_changes(&source, &destination).unwrap();

        assert_eq!(
            fs::read_to_string(destination.join("my file \"quoted\".txt")).unwrap(),
            "spaces\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("日本語 ファイル.txt")).unwrap(),
            "unicode\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("dir with space").join("inner file.txt")).unwrap(),
            "nested\n"
        );
    }

    #[test]
    fn copy_rejects_same_source_and_destination() {
        let repo = init_test_repo();
        assert!(copy_uncommitted_changes(repo.path(), repo.path()).is_err());
    }

    #[test]
    fn has_origin_remote_true_with_bare_remote_false_without() {
        let repo = init_test_repo();
        assert!(!has_origin_remote(repo.path()).unwrap());

        let bare = tempfile::tempdir().unwrap();
        run_git(bare.path(), &["init", "--bare", "-b", "main"]);
        run_git(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        assert!(has_origin_remote(repo.path()).unwrap());
    }

    /// A branch counts as pushed when a remote-tracking ref carries its name or
    /// it tracks one; a branch whose name is only a PREFIX of a pushed one, or
    /// that tracks another local branch, does not.
    #[test]
    fn branch_is_pushed_reads_tracking_refs_and_upstreams() {
        let repo = init_test_repo();
        let git = worktree_git(repo.path());
        git(&["branch", "feat"]);
        git(&["branch", "local-only"]);
        git(&["branch", "tracks-local", "--track", "main"]);
        git(&["branch", "upstreamed"]);
        assert!(!branch_is_pushed(repo.path(), "feat").unwrap());

        // A pushed copy under another name, and one under a longer name.
        git(&["update-ref", "refs/remotes/origin/feat/more", "HEAD"]);
        git(&["update-ref", "refs/remotes/fork/feat", "HEAD"]);
        git(&["update-ref", "refs/remotes/origin/elsewhere", "HEAD"]);
        git(&["remote", "add", "origin", "/nowhere"]);
        git(&["remote", "add", "fork", "/nowhere"]);
        git(&["config", "branch.upstreamed.remote", "origin"]);
        git(&["config", "branch.upstreamed.merge", "refs/heads/elsewhere"]);

        assert!(branch_is_pushed(repo.path(), "feat").unwrap());
        assert!(branch_is_pushed(repo.path(), "upstreamed").unwrap());
        assert!(!branch_is_pushed(repo.path(), "local-only").unwrap());
        assert!(!branch_is_pushed(repo.path(), "tracks-local").unwrap());
        assert!(!branch_is_pushed(repo.path(), "fe").unwrap());
    }

    /// A remote's name may hold a slash, and so may a branch's, so a
    /// remote-tracking ref is read against the remotes this clone has rather
    /// than split at its first slash: `refs/remotes/team/a/feat` is `feat` on
    /// `team/a`, not `a/feat` on a `team` nobody configured.
    #[test]
    fn branch_is_pushed_reads_remote_names_with_slashes() {
        let repo = init_test_repo();
        let git = worktree_git(repo.path());
        git(&["branch", "feat"]);
        git(&["branch", "a/feat"]);
        git(&["remote", "add", "team/a", "/nowhere"]);
        git(&["update-ref", "refs/remotes/team/a/feat", "HEAD"]);
        assert!(branch_is_pushed(repo.path(), "feat").unwrap());
        assert!(!branch_is_pushed(repo.path(), "a/feat").unwrap());

        git(&["remote", "add", "origin", "/nowhere"]);
        git(&["update-ref", "refs/remotes/origin/a/feat", "HEAD"]);
        assert!(branch_is_pushed(repo.path(), "a/feat").unwrap());
    }

    #[test]
    fn tracking_remote_finds_a_branch_on_a_remote_whose_name_holds_a_slash() {
        let repo = init_test_repo();
        let git = worktree_git(repo.path());
        git(&["remote", "add", "team/a", "/nowhere"]);
        git(&["update-ref", "refs/remotes/team/a/feat", "HEAD"]);
        assert_eq!(tracking_remote(repo.path(), "feat").unwrap(), "team/a");
        assert!(tracking_remote(repo.path(), "a/feat").is_err());
    }

    /// The probe asks git, which can stall on a wedged filesystem, so it is
    /// bounded: past its wait it gives up with an error rather than hold the
    /// thread that asked.
    #[test]
    fn branch_is_pushed_gives_up_at_its_wait() {
        let repo = init_test_repo();
        let err = branch_is_pushed_within(repo.path(), "main", std::time::Duration::ZERO)
            .expect_err("no git answers in no time");
        assert!(err.to_string().contains("did not answer"), "{err}");
    }

    // ── rename_branch tests ──────────────────────────────────────

    #[test]
    fn rename_branch_succeeds() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "old-name");

        rename_branch(&wt, "old-name", "new-name").unwrap();

        let branch = current_branch(&wt).unwrap();
        assert_eq!(branch, "new-name");
    }

    #[test]
    fn rename_branch_fails_on_conflict() {
        let repo = init_test_repo();
        let wt1 = add_worktree(repo.path(), "branch-a");
        let _wt2 = add_worktree(repo.path(), "branch-b");

        let result = rename_branch(&wt1, "branch-a", "branch-b");
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("rename failed"),
            "error should mention rename failure"
        );

        let branch = current_branch(&wt1).unwrap();
        assert_eq!(branch, "branch-a");
    }

    #[test]
    fn rename_branch_fails_on_invalid_name() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "valid-name");

        // Git rejects branch names with spaces and other invalid characters.
        let result = rename_branch(&wt, "valid-name", "has spaces");
        assert!(result.is_err());

        let branch = current_branch(&wt).unwrap();
        assert_eq!(branch, "valid-name");
    }

    #[test]
    fn rename_branch_fails_when_old_name_wrong() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "real-branch");

        let result = rename_branch(&wt, "nonexistent", "new-name");
        assert!(result.is_err());

        let branch = current_branch(&wt).unwrap();
        assert_eq!(branch, "real-branch");
    }

    #[test]
    fn rename_branch_noop_same_name() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "same-name");

        rename_branch(&wt, "same-name", "same-name").unwrap();

        let branch = current_branch(&wt).unwrap();
        assert_eq!(branch, "same-name");
    }

    #[test]
    fn wait_child_or_kill_times_out_and_kills_a_wedged_child() {
        // A hung child must be killed once the deadline passes, and the error
        // must say so: this is what keeps a wedged `git branch -m` from
        // stranding the rename worker forever.
        use std::time::{Duration, Instant};
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let start = Instant::now();
        let err = wait_child_or_kill(&mut child, Duration::from_millis(100), "sleep").unwrap_err();
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "must return promptly after the timeout, not wait for the child"
        );
        assert!(
            err.to_string().contains("timed out"),
            "error should report the timeout, got: {err}"
        );
        assert!(
            child.try_wait().unwrap().is_some(),
            "the timed-out child must have been reaped, not left a zombie"
        );
    }

    #[test]
    fn wait_child_or_kill_returns_status_for_a_fast_child() {
        use std::time::Duration;
        let mut child = Command::new("true").spawn().unwrap();
        let status = wait_child_or_kill(&mut child, Duration::from_secs(5), "true").unwrap();
        assert!(status.success());
    }

    // ── branch_exists tests ────────────────────────────────────

    #[test]
    fn branch_exists_returns_none_for_nonexistent() {
        let repo = init_test_repo();
        assert_eq!(branch_exists(repo.path(), "no-such-branch"), None);
    }

    #[test]
    fn branch_exists_returns_local_for_existing_branch() {
        let repo = init_test_repo();
        let _wt = add_worktree(repo.path(), "feature-x");
        assert_eq!(
            branch_exists(repo.path(), "feature-x"),
            Some(BranchLocation::Local)
        );
    }

    /// The create-agent branch preflight (the single-source decision both
    /// surfaces consume): a name matching no existing branch is Fresh, and a
    /// name matching a local branch is `ExistingBranch` (so the surface can ask
    /// for consent before attaching to that branch's history).
    #[test]
    fn create_agent_branch_preflight_reports_fresh_for_a_new_name() {
        let repo = init_test_repo();
        assert_eq!(
            create_agent_branch_preflight(repo.path(), "brand-new"),
            CreateAgentBranchPlan::Fresh
        );
    }

    #[test]
    fn create_agent_branch_preflight_reports_existing_branch_with_location() {
        let repo = init_test_repo();
        let _wt = add_worktree(repo.path(), "feature-x");
        assert_eq!(
            create_agent_branch_preflight(repo.path(), "feature-x"),
            CreateAgentBranchPlan::ExistingBranch {
                location: BranchLocation::Local
            }
        );
    }

    // ── create_worktree_existing_branch tests ────────────────

    #[test]
    fn create_worktree_existing_branch_succeeds_for_local_branch() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "reuse-me"]);
        let worktrees_root = repo.path().join("wt-root");
        let (name, path) =
            create_worktree_existing_branch(repo.path(), &worktrees_root, "proj", "reuse-me")
                .unwrap();
        assert_eq!(name, "reuse-me");
        assert!(path.exists());
        assert_eq!(current_branch(&path).unwrap(), "reuse-me");
    }

    // ── refnames are positionals, not options ────────────────
    //
    // Every git subcommand below takes a refname in a positional slot. Without a
    // `--` separator git reads a leading-dash argument as an option, so a
    // refname that looks like one is silently obeyed as a flag instead of being
    // rejected as the ref it is. Git's own `check-ref-format` blocks a
    // dash-LEADING branch through `git branch`, but plumbing (`update-ref`)
    // creates such a ref outright, and a non-leading component may begin with a
    // dash (`foo/-bar`) through the porcelain, so these names do reach dux.
    // Each test below pins the corrected reading: the argument is a REF.

    /// Unlike the three below, this one passed before the `--` was added, and
    /// the reason is worth writing down rather than leaving for someone to
    /// rediscover. In isolation `git worktree add <path> --force` really does
    /// obey the flag and check out HEAD. At THIS call shape it cannot, because
    /// the worktree path is derived from the same string, so the branch git
    /// then infers from the path's last component is itself `--force`, which
    /// `check-ref-format` refuses. Every option-looking name was measured
    /// against this shape and all of them fail one way or another. The `--` is
    /// therefore defence in depth here, and this test pins the reading so a
    /// later change that decouples the path from the branch cannot quietly
    /// re-open the door.
    #[test]
    fn create_worktree_existing_branch_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        let worktrees_root = repo.path().join("wt-root");
        let result =
            create_worktree_existing_branch(repo.path(), &worktrees_root, "proj", "--force");
        assert!(
            result.is_err(),
            "an option-looking branch must be refused, not obeyed as a flag: {result:?}"
        );
        assert!(
            !worktrees_root.join("proj").join("--force").exists(),
            "no worktree should have been created"
        );
    }

    /// The `--` makes git read the name as a ref, but it does not make git
    /// ATTACH it. Measured on git 2.55 against a `update-ref`-created
    /// `refs/heads/--force`: `git worktree add <path> -- --force` prints
    /// "Preparing worktree (detached HEAD ...)" and exits 0. The recreate path
    /// decouples the worktree path from the branch name, so this shape is
    /// reachable and the previous test's path-derived refusal does not cover it.
    #[test]
    fn add_worktree_existing_branch_at_attaches_an_option_looking_branch() {
        let repo = init_test_repo();
        let head = head_commit(repo.path()).unwrap();
        // Plumbing, because `git branch` refuses a dash-leading name.
        run_git(repo.path(), &["update-ref", "refs/heads/--force", &head]);
        let worktree = repo.path().join("recreated");
        add_worktree_existing_branch_at(repo.path(), &worktree, "--force").unwrap();
        assert_eq!(
            current_branch_opt(&worktree).unwrap().as_deref(),
            Some("--force"),
            "the worktree must be ON the branch, not on a detached HEAD"
        );
    }

    /// The `-b` slot is positional too, so a dash-leading NEW branch name
    /// reaches `worktree add`'s internal `git branch` as a flag. Measured on
    /// git 2.55: exit 255, ``unknown switch `x'``, and nothing left on disk. Loud
    /// rather than silent, so there is nothing to fix; pinned so a later git
    /// that starts obeying the flag is a failing test rather than a surprise.
    #[test]
    fn add_worktree_new_branch_at_refuses_an_option_looking_new_branch() {
        let repo = init_test_repo();
        let worktree = repo.path().join("minted");
        let result = add_worktree_new_branch_at(repo.path(), &worktree, "-x", Some("HEAD"));
        assert!(result.is_err(), "expected a refused add: {result:?}");
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "\"-x\" is not a valid branch name");
        assert_eq!(
            crate::answer::reason_of(&error).segments,
            Some(vec![
                crate::prose::ProseSegment::Name {
                    name: "-x".to_string(),
                    quoted: true,
                },
                crate::prose::ProseSegment::Text(" is not a valid branch name".to_string()),
            ])
        );
        assert!(!worktree.exists(), "no worktree should have been created");
    }

    /// A worktree prune landing inside `git worktree add` deletes the add's
    /// admin folder; the add dies, git cleans up the checkout folder, and the
    /// branch dux created for it beforehand stays. The first add here really runs and
    /// really loses its admin folder (a hook deletes it), so git leaves exactly
    /// that. Only the stderr is swapped, because a hook can strike no earlier
    /// than git's checkout step, after the `locked` write a prune races: it is
    /// replaced with what git 2.53 prints when the folder vanishes before that
    /// write under `git -C <repo> worktree add` (captured with fault injection),
    /// which names the folder RELATIVE to the repository.
    #[test]
    fn worktree_add_that_loses_the_prune_race_is_retried_once() {
        let repo = init_test_repo();
        let worktrees_root = tempfile::tempdir().unwrap();
        let sibling = worktrees_root.path().join("proj").join("sibling");
        add_worktree_new_branch_at(repo.path(), &sibling, "sibling", None).unwrap();
        run_git(repo.path(), &["branch", "bystander"]);
        let stdout = |cwd: &Path, args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let refs = || {
            stdout(
                repo.path(),
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            )
        };
        let refs_before = refs();
        let head = head_commit(repo.path()).unwrap();

        let hooks = tempfile::tempdir().unwrap();
        let struck = hooks.path().join("struck");
        let hook = hooks.path().join("reference-transaction");
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\ncase \"$GIT_DIR\" in */worktrees/*) \
                 printf %s \"$GIT_DIR\" > '{}'; rm -rf \"$GIT_DIR\" ;; esac\n",
                struck.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let hooks_path = hooks.path().to_path_buf();
        WORKTREE_ADD_FAULT.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |command: &mut Command| {
                let output = command
                    .env("GIT_CONFIG_COUNT", "1")
                    .env("GIT_CONFIG_KEY_0", "core.hooksPath")
                    .env("GIT_CONFIG_VALUE_0", &hooks_path)
                    .output()?;
                assert!(!output.status.success(), "the struck add should fail");
                let admin = PathBuf::from(fs::read_to_string(&struck).unwrap());
                let name = admin.file_name().unwrap().to_string_lossy().into_owned();
                Ok(std::process::Output {
                    stderr: format!(
                        "Preparing worktree (checking out 'fresh')\n\
                         fatal: could not open '.git/worktrees/{name}/locked' for writing: \
                         No such file or directory\n"
                    )
                    .into_bytes(),
                    ..output
                })
            }));
        });

        let (_, worktree) = create_worktree_from_start_point(
            repo.path(),
            worktrees_root.path(),
            "proj",
            None,
            Some("fresh"),
        )
        .expect("the retry should land the worktree");
        assert!(
            WORKTREE_ADD_FAULT.with(|slot| slot.borrow().is_none()),
            "the first add must have run through the injected fault"
        );

        assert_eq!(
            current_branch_opt(&worktree).unwrap().as_deref(),
            Some("fresh")
        );
        assert_eq!(head_commit(&worktree).unwrap(), head);
        let mut expected_refs: Vec<String> = refs_before.lines().map(str::to_string).collect();
        expected_refs.push(format!("refs/heads/fresh {head}"));
        expected_refs.sort();
        let mut refs_after: Vec<String> = refs().lines().map(str::to_string).collect();
        refs_after.sort();
        assert_eq!(refs_after, expected_refs, "only the new branch may appear");
        let listed = stdout(repo.path(), &["worktree", "list", "--porcelain", "-z"]);
        let mut registered: Vec<PathBuf> = parse_worktree_registrations(listed.as_bytes())
            .into_iter()
            .map(|entry| entry.path.canonicalize().unwrap())
            .collect();
        registered.sort();
        let mut expected_registered = vec![
            repo.path().canonicalize().unwrap(),
            sibling.canonicalize().unwrap(),
            worktree.canonicalize().unwrap(),
        ];
        expected_registered.sort();
        assert_eq!(registered, expected_registered);
        assert_eq!(
            current_branch_opt(&sibling).unwrap().as_deref(),
            Some("sibling"),
            "the sibling worktree must still work"
        );
    }

    /// The `LC_ALL` a built git command carries, when it sets one.
    fn lc_all(command: &Command) -> Option<String> {
        command
            .get_envs()
            .filter(|(key, _)| *key == "LC_ALL")
            .last()
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    /// The three commands whose output dux decides on by its English words run
    /// with git's messages untranslated: a translated git's `fatal:` and `error:`
    /// lines would stop the identity retry, the sign-in refusal and the
    /// prune-race retry from ever firing.
    #[test]
    fn the_git_commands_whose_words_dux_reads_ask_for_no_translation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(
            lc_all(&commit_tree_command(root, "tree", &[])).as_deref(),
            Some("C"),
            "git commit-tree's identity refusal is matched"
        );
        assert_eq!(
            lc_all(&fetch_origin_command(root, StartedBy::Background)).as_deref(),
            Some("C"),
            "git fetch's sign-in refusal is matched"
        );
        assert_eq!(
            lc_all(&worktree_add_command(root, &root.join("agent"), "agent")).as_deref(),
            Some("C"),
            "git worktree add's prune-race refusal is matched"
        );
    }

    /// Which adds the admin-folder strike hits.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Strikes {
        /// Only the first add.
        FirstAddOnly,
        /// Every add.
        EveryAdd,
    }

    /// A `post-checkout` hook in the fixture repository that deletes the new
    /// worktree's admin folder, which is what another program's prune landing
    /// after git's checkout step does: `worktree add` still exits 0, and the
    /// copy's `.git` file points at nothing. `strikes` says whether only the
    /// first add is struck.
    fn strike_admin_folder_after_checkout(repo: &Path, strikes: Strikes) -> tempfile::TempDir {
        let hooks = tempfile::tempdir().unwrap();
        let marker = hooks.path().join("struck");
        let guard = if strikes == Strikes::FirstAddOnly {
            format!("[ -e '{0}' ] && exit 0; : > '{0}'\n", marker.display())
        } else {
            String::new()
        };
        let hook = hooks.path().join("post-checkout");
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\n{guard}admin=$(git rev-parse --absolute-git-dir)\n\
                 case \"$admin\" in */worktrees/*) rm -rf \"$admin\" ;; esac\nexit 0\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        run_git(
            repo,
            &["config", "core.hooksPath", hooks.path().to_str().unwrap()],
        );
        hooks
    }

    /// git reports the add as done, but something removed the copy's admin
    /// folder after the checkout: dux sees git cannot read the copy, removes
    /// the folder that add made, and adds it once more.
    #[test]
    fn a_worktree_git_cannot_read_after_a_successful_add_is_recreated_once() {
        let repo = init_test_repo();
        let head = head_commit(repo.path()).unwrap();
        let _hooks = strike_admin_folder_after_checkout(repo.path(), Strikes::FirstAddOnly);
        let worktrees_root = tempfile::tempdir().unwrap();

        let (_, worktree) = create_worktree_from_start_point(
            repo.path(),
            worktrees_root.path(),
            "proj",
            None,
            Some("fresh"),
        )
        .expect("the second add should land a working copy git can read");

        assert_eq!(
            current_branch_opt(&worktree).unwrap().as_deref(),
            Some("fresh")
        );
        assert_eq!(head_commit(&worktree).unwrap(), head);
        assert!(matches!(registration_at(repo.path(), &worktree), Ok(true)));

        run_git(repo.path(), &["branch", "existing"]);
        let existing = worktrees_root.path().join("proj").join("existing");
        let _hooks = strike_admin_folder_after_checkout(repo.path(), Strikes::FirstAddOnly);
        add_worktree_existing_branch_at(repo.path(), &existing, "existing")
            .expect("the existing-branch path recreates it too");
        assert_eq!(
            current_branch_opt(&existing).unwrap().as_deref(),
            Some("existing")
        );
    }

    /// When every add comes out unreadable, dux stops after the second one and
    /// says so, removing only the folder and the branch it made itself. A
    /// folder that was there before the add is never removed.
    #[test]
    fn a_worktree_that_stays_unreadable_fails_loudly_and_removes_only_what_dux_made() {
        let repo = init_test_repo();
        let _hooks = strike_admin_folder_after_checkout(repo.path(), Strikes::EveryAdd);
        let worktrees_root = tempfile::tempdir().unwrap();
        let project = worktrees_root.path().join("proj");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("keep"), "user data").unwrap();
        let branch_exists = |name: &str| {
            test_support::git_command()
                .args(["rev-parse", "--verify", "--quiet"])
                .arg(format!("refs/heads/{name}"))
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success()
        };

        let worktree = project.join("fresh");
        let err = add_worktree_new_branch_at(repo.path(), &worktree, "fresh", None)
            .expect_err("a copy that stays unreadable must fail the add");
        let message = format!("{err:#}");
        assert!(
            message.contains(&worktree.display().to_string()) && message.contains("try again"),
            "the failure must name the folder and say what to do: {message}"
        );
        assert!(
            fs::symlink_metadata(&worktree).is_err(),
            "the folder dux made is removed"
        );
        assert!(!branch_exists("fresh"), "the minted branch is removed");
        assert_eq!(
            fs::read_to_string(project.join("keep")).unwrap(),
            "user data"
        );

        run_git(repo.path(), &["branch", "theirs"]);
        let preexisting = project.join("theirs");
        fs::create_dir(&preexisting).unwrap();
        add_worktree_existing_branch_at(repo.path(), &preexisting, "theirs")
            .expect_err("an unreadable copy in a folder that was already there fails");
        assert!(
            preexisting.is_dir(),
            "a folder that pre-existed is left alone"
        );
        assert!(branch_exists("theirs"), "a branch dux did not make is kept");
    }

    /// A folder name git prints exactly but that is not plain text (a trailing
    /// space, or bytes that are not UTF-8) is still the copy git can read, so
    /// the add succeeds on its first attempt.
    #[test]
    fn a_worktree_whose_path_is_not_plain_text_is_read_as_readable() {
        let repo = init_test_repo();
        let root = tempfile::tempdir().unwrap();
        let spaced = root.path().join("ends in a space ");
        add_worktree_new_branch_at(repo.path(), &spaced, "spaced", None)
            .expect("a trailing space is part of the folder's name");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = root
                .path()
                .join(std::ffi::OsStr::from_bytes(b"not-utf8-\xff"));
            add_worktree_new_branch_at(repo.path(), &raw, "raw", None)
                .expect("a name that is not UTF-8 is still a folder git can read");
        }
    }

    /// The cleanup removes the folder dux made for the add and nothing that has
    /// come to stand at its path since, even an older copy of this same
    /// repository that git no longer has a record of.
    #[test]
    fn an_older_copy_swapped_in_after_the_add_is_never_removed() {
        let repo = init_test_repo();
        let _hooks = strike_admin_folder_after_checkout(repo.path(), Strikes::EveryAdd);
        run_git(repo.path(), &["branch", "older"]);
        run_git(repo.path(), &["branch", "swapped"]);
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().canonicalize().unwrap();
        let older = parent.join("older");
        add_worktree_retrying_a_pruned_admin_folder(repo.path(), &older, "older", &mut || Ok(()))
            .unwrap();
        fs::write(older.join("keep"), "older copy").unwrap();

        let path = parent.join("swapped");
        let owned = OwnedFolder::create(&parent, &path).unwrap();
        add_worktree_retrying_a_pruned_admin_folder(repo.path(), &path, "swapped", &mut || Ok(()))
            .unwrap();
        fs::rename(&path, parent.join("moved-away")).unwrap();
        fs::rename(&older, &path).unwrap();

        owned
            .confirm_checkout(repo.path())
            .expect_err("the older copy is not the folder dux made");
        remove_unreadable_worktree(repo.path(), &owned)
            .expect_err("the older copy must not be removed");
        assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "older copy");
    }

    /// A failed attach removes the branch dux minted for it, unless something
    /// checked that branch out in the meantime: deleting it then would leave
    /// that worktree on a branch that no longer exists.
    #[test]
    fn a_failed_worktree_add_keeps_its_minted_branch_only_while_it_is_checked_out() {
        let repo = init_test_repo();
        let head = head_commit(repo.path()).unwrap();
        let branch_exists = |name: &str| {
            test_support::git_command()
                .args(["rev-parse", "--verify", "--quiet"])
                .arg(format!("refs/heads/{name}"))
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success()
        };

        // Something already sits at the path, so the add fails with the branch
        // checked out nowhere.
        let occupied = repo.path().join("occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("file"), "x").unwrap();
        add_worktree_new_branch_at(repo.path(), &occupied, "orphan", None)
            .expect_err("an occupied path fails the add");
        assert!(
            !branch_exists("orphan"),
            "the minted branch must be removed"
        );

        // Another worktree checks the branch out between dux creating it and
        // attaching it, so dux's own attach then fails for real.
        let other = repo.path().join("other");
        let other_for_fault = other.clone();
        let repo_for_fault = repo.path().to_path_buf();
        WORKTREE_ADD_FAULT.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |command: &mut Command| {
                run_git(
                    &repo_for_fault,
                    &[
                        "worktree",
                        "add",
                        other_for_fault.to_str().unwrap(),
                        "--",
                        "taken",
                    ],
                );
                command.output()
            }));
        });
        let ours = repo.path().join("ours");
        add_worktree_new_branch_at(repo.path(), &ours, "taken", None)
            .expect_err("a branch checked out elsewhere cannot be attached");
        assert!(
            WORKTREE_ADD_FAULT.with(|slot| slot.borrow().is_none()),
            "the add must have run through the injected checkout"
        );
        assert!(!ours.exists(), "the failed add leaves nothing at its path");
        assert!(branch_exists("taken"), "a checked-out branch must be kept");
        assert_eq!(
            run_git_capture(repo.path(), &["rev-parse", "refs/heads/taken"], "read").unwrap(),
            head
        );
        assert_eq!(
            current_branch_opt(&other).unwrap().as_deref(),
            Some("taken"),
            "the other worktree must still be on its branch"
        );
        assert_eq!(head_commit(&other).unwrap(), head);
    }

    #[test]
    fn switch_branch_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        // Without `--`, `git switch --detach` detaches HEAD instead of failing.
        let result = switch_branch(
            repo.path(),
            "--detach",
            &crate::checkout_move::CheckoutMoveGuard::default(),
        );
        assert!(result.is_err(), "expected a refused switch: {result:?}");
        assert_eq!(
            current_branch(repo.path()).unwrap(),
            "main",
            "HEAD must not have been detached"
        );
    }

    /// A clone of a non-bare `origin` on `main`, both of them scratch
    /// repositories on this machine, so nothing here reaches a network.
    fn clone_of_local_origin() -> (tempfile::TempDir, tempfile::TempDir) {
        let origin = init_test_repo();
        let repo = tempfile::tempdir().unwrap();
        run_git(
            origin.path(),
            &[
                "clone",
                "-q",
                origin.path().to_string_lossy().as_ref(),
                repo.path().to_string_lossy().as_ref(),
            ],
        );
        run_git(repo.path(), &["config", "user.name", "t"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        (origin, repo)
    }

    fn choice_names(choices: &[BranchChoice]) -> Vec<&str> {
        choices.iter().map(|c| c.name.as_str()).collect()
    }

    /// Every local branch, every branch only origin has, and nothing twice: a
    /// branch on both sides is the local one. `origin/HEAD` is a pointer, not
    /// a branch. A branch another worktree has checked out names that
    /// worktree, because git will not check it out a second time, while the
    /// branch the project's own folder is on is simply the current one.
    #[test]
    fn list_branches_lists_local_and_origin_only_branches_and_names_their_holders() {
        let (origin, repo) = clone_of_local_origin();
        run_git(origin.path(), &["branch", "develop"]);
        run_git(repo.path(), &["fetch", "-q", "origin"]);
        run_git(repo.path(), &["branch", "feature"]);
        let held = add_worktree(repo.path(), "agent");

        let choices = list_branches(repo.path()).unwrap();

        assert_eq!(
            choice_names(&choices),
            ["agent", "feature", "main", "develop"]
        );
        let by_name = |name: &str| choices.iter().find(|c| c.name == name).unwrap();
        assert_eq!(by_name("main").location, BranchLocation::Local);
        assert_eq!(
            by_name("main").held_by,
            None,
            "the project folder's own branch is the current one, not a held one"
        );
        assert_eq!(by_name("feature").held_by, None);
        assert_eq!(by_name("develop").location, BranchLocation::Remote);
        assert_eq!(
            by_name("agent")
                .held_by
                .as_deref()
                .map(|p| p.canonicalize().unwrap()),
            Some(held.canonicalize().unwrap())
        );
    }

    // Linux only, for the reason `repo_path_kind_classifies_repos_under_non_utf8_paths`
    // gives.
    #[cfg(target_os = "linux")]
    #[test]
    fn list_branches_reads_the_project_folder_under_a_non_utf8_path_as_its_own() {
        use std::os::unix::ffi::OsStrExt;
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join(std::ffi::OsStr::from_bytes(b"rep\xFFo"));
        std::fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main"]);
        run_git(&repo, &["config", "user.name", "t"]);
        run_git(&repo, &["config", "user.email", "t@t"]);
        run_git(&repo, &["commit", "--allow-empty", "-q", "-m", "init"]);

        let choices = list_branches(&repo).unwrap();

        let main = choices.iter().find(|c| c.name == "main").unwrap();
        assert_eq!(
            main.held_by, None,
            "the project folder's own branch is the current one, not a held one"
        );
    }

    /// A name `git check-ref-format --branch` refuses is left out rather than
    /// offered: a dash-leading one (which plumbing can create) would be read as
    /// an option by the very switch it is offered for. A non-leading dash is a
    /// real branch name and stays.
    #[test]
    fn list_branches_drops_names_git_refuses_as_branch_names() {
        let (origin, repo) = clone_of_local_origin();
        run_git(origin.path(), &["update-ref", "refs/heads/-x", "HEAD"]);
        run_git(
            origin.path(),
            &["update-ref", "refs/heads/foo/-bar", "HEAD"],
        );
        run_git(repo.path(), &["fetch", "-q", "origin"]);
        run_git(repo.path(), &["update-ref", "refs/heads/--force", "HEAD"]);
        run_git(repo.path(), &["update-ref", "refs/heads/HEAD", "HEAD"]);

        let choices = list_branches(repo.path()).unwrap();

        assert_eq!(choice_names(&choices), ["main", "foo/-bar"]);
    }

    /// The local branch is created with an explicit tracking command, so it
    /// does not depend on `checkout.guess`, which a user may have turned off.
    #[test]
    fn create_tracking_branch_tracks_origin_even_with_checkout_guess_off() {
        let (origin, repo) = clone_of_local_origin();
        run_git(origin.path(), &["branch", "develop"]);
        run_git(repo.path(), &["fetch", "-q", "origin"]);
        run_git(repo.path(), &["config", "checkout.guess", "false"]);

        create_tracking_branch_from(repo.path(), "develop", "origin").unwrap();

        assert!(local_branch_exists(repo.path(), "develop"));
        let upstream = run_git_capture(
            repo.path(),
            &["rev-parse", "--abbrev-ref", "develop@{upstream}"],
            "read the upstream",
        )
        .unwrap();
        assert_eq!(upstream, "origin/develop");
        assert_eq!(
            current_branch(repo.path()).unwrap(),
            "main",
            "creating the branch does not switch to it"
        );
    }

    /// Behind `--`, a dash-leading name is a branch name git refuses, never a
    /// flag it obeys, and a non-leading dash is an ordinary branch.
    #[test]
    fn create_tracking_branch_reads_an_option_looking_name_as_a_branch() {
        let (origin, repo) = clone_of_local_origin();
        run_git(origin.path(), &["update-ref", "refs/heads/--force", "HEAD"]);
        run_git(
            origin.path(),
            &["update-ref", "refs/heads/foo/-bar", "HEAD"],
        );
        run_git(repo.path(), &["fetch", "-q", "origin"]);

        let refused = create_tracking_branch_from(repo.path(), "--force", "origin");
        assert!(refused.is_err(), "expected a refusal: {refused:?}");
        assert!(!local_branch_exists(repo.path(), "--force"));

        create_tracking_branch_from(repo.path(), "foo/-bar", "origin").unwrap();
        assert!(local_branch_exists(repo.path(), "foo/-bar"));
    }

    /// The fetch brings in what origin has now, option-looking names included,
    /// each read as the ref it is.
    #[test]
    fn fetch_origin_bounded_fetches_origin_and_reads_option_looking_refs_literally() {
        let (origin, repo) = clone_of_local_origin();
        run_git(origin.path(), &["branch", "develop"]);
        run_git(origin.path(), &["update-ref", "refs/heads/--prune", "HEAD"]);

        fetch_origin_bounded(
            repo.path(),
            std::time::Duration::from_secs(30),
            StartedBy::User,
        )
        .unwrap();

        assert!(ref_exists(repo.path(), "refs/remotes/origin/develop"));
        assert!(ref_exists(repo.path(), "refs/remotes/origin/--prune"));
    }

    /// An origin that cannot be reached is a reported failure, not a hang.
    #[test]
    fn fetch_origin_bounded_reports_an_unreachable_origin() {
        let repo = init_test_repo();
        let gone = repo.path().join("no-such-origin.git");
        run_git(
            repo.path(),
            &["remote", "add", "origin", gone.to_string_lossy().as_ref()],
        );

        let error = fetch_origin_bounded(
            repo.path(),
            std::time::Duration::from_secs(30),
            StartedBy::User,
        )
        .expect_err("a missing origin cannot be fetched");
        assert!(error.to_string().contains("git fetch origin"), "{error}");
    }

    /// A fetch that does not answer is stopped at the bound, its whole process
    /// group with it. The stand-in `upload-pack` sleeps before serving, the way
    /// a wedged remote does, and it is a local command, so no network is used.
    #[test]
    fn fetch_origin_bounded_stops_a_fetch_that_outlives_its_bound() {
        let (_origin, repo) = clone_of_local_origin();
        run_git(
            repo.path(),
            &[
                "config",
                "remote.origin.uploadpack",
                "sleep 20; git upload-pack",
            ],
        );

        let started = std::time::Instant::now();
        let error = fetch_origin_bounded(
            repo.path(),
            std::time::Duration::from_millis(300),
            StartedBy::User,
        )
        .expect_err("the fetch outlives its bound");
        assert_eq!(
            error.to_string(),
            "git fetch origin timed out after 1s and was stopped",
            "typed, and in whole seconds"
        );
        assert!(error.downcast_ref::<FetchTimedOut>().is_some(), "{error}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the bound must stop the fetch, took {:?}",
            started.elapsed()
        );
    }

    /// git's own reason reaches the caller when it exits before reading a list
    /// bigger than the pipe holds, not the broken pipe the write then hits.
    #[test]
    fn a_pathspec_command_that_exits_early_reports_gits_reason() {
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let paths: Vec<String> = (0..20_000)
            .map(|i| format!("some/long/path/{i}.txt"))
            .collect();

        let error = run_pathspecs_output(
            &gone,
            &["add"],
            &paths,
            PathspecMagic::AllLiteral,
            "git add",
            None,
        )
        .expect_err("the worktree is gone");
        let message = error.to_string();
        assert!(message.contains("gone"), "{message}");
        assert!(!message.contains("Broken pipe"), "{message}");
    }

    /// A push runs in a session of its own and is told never to ask, so its
    /// transport has no terminal to prompt on. The stand-in `receive-pack`
    /// records what it was handed and then serves the push.
    #[test]
    fn push_runs_detached_from_the_terminal_and_never_prompts() {
        let (_origin, repo) = clone_of_local_origin();
        run_git(repo.path(), &["switch", "-q", "-c", "feature"]);
        let seen = repo.path().join(".git").join("seen");
        run_git(
            repo.path(),
            &[
                "config",
                "remote.origin.receivepack",
                &format!(
                    "echo \"$GIT_TERMINAL_PROMPT $(ps -o sid= -p $$)\" > '{}'; git receive-pack",
                    seen.display()
                ),
            ],
        );

        push(repo.path(), TEST_NETWORK_TIMEOUT, StartedBy::User).unwrap();

        let seen = std::fs::read_to_string(&seen).unwrap();
        let mut fields = seen.split_whitespace();
        assert_eq!(fields.next(), Some("0"), "{seen}");
        let own_session = rustix::process::getsid(None)
            .unwrap()
            .as_raw_nonzero()
            .get();
        assert_ne!(
            fields.next().and_then(|sid| sid.parse::<i32>().ok()),
            Some(own_session),
            "the push shares dux's session, so it can reach its terminal: {seen}"
        );
    }

    /// A push whose remote does not answer is stopped at the bound.
    #[test]
    fn push_stops_a_push_that_outlives_its_bound() {
        let (_origin, repo) = clone_of_local_origin();
        run_git(repo.path(), &["switch", "-q", "-c", "feature"]);
        run_git(
            repo.path(),
            &[
                "config",
                "remote.origin.receivepack",
                "sleep 20; git receive-pack",
            ],
        );

        let started = std::time::Instant::now();
        let error = push(
            repo.path(),
            Some(std::time::Duration::from_millis(300)),
            StartedBy::User,
        )
        .expect_err("the push outlives its bound");
        assert!(error.downcast_ref::<KnownCause>().is_some(), "{error}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the bound must stop the push, took {:?}",
            started.elapsed()
        );
    }

    /// With no bound (`[git] network_timeout_seconds = 0`) a slow push is
    /// waited out rather than stopped.
    #[test]
    fn push_with_no_bound_waits_for_a_slow_remote() {
        let (_origin, repo) = clone_of_local_origin();
        run_git(repo.path(), &["switch", "-q", "-c", "feature"]);
        run_git(
            repo.path(),
            &[
                "config",
                "remote.origin.receivepack",
                "sleep 1; git receive-pack",
            ],
        );

        push(repo.path(), None, StartedBy::User).unwrap();

        assert!(ref_exists(repo.path(), "refs/remotes/origin/feature"));
    }

    /// The pull request fetch is told never to ask either.
    #[test]
    fn a_pull_request_fetch_never_prompts() {
        let (origin, repo) = clone_of_local_origin();
        run_git(origin.path(), &["update-ref", "refs/pull/7/head", "HEAD"]);
        let seen = repo.path().join(".git").join("seen");
        run_git(
            repo.path(),
            &[
                "config",
                "remote.origin.uploadpack",
                &format!(
                    "echo \"$GIT_TERMINAL_PROMPT\" > '{}'; git upload-pack",
                    seen.display()
                ),
            ],
        );

        fetch_pull_request_head(
            repo.path(),
            7,
            "pr-7",
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
        )
        .unwrap();

        assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), "0");
    }

    /// The web worktree manager offers "Delete worktree", and the user asked to
    /// remove a WORKTREE and nothing else. `remove_worktree` additionally runs
    /// `git branch -D`, which force-deletes the branch even when it holds
    /// unmerged commits, so the manager needs a variant that stops at the
    /// worktree. Pin both halves of that: the directory is gone and the branch
    /// is still listed.
    #[test]
    fn remove_worktree_keep_branch_removes_the_directory_and_leaves_the_branch() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "keepme");
        assert!(wt.exists());

        remove_worktree_keep_branch(repo.path(), &wt).unwrap();

        assert!(!wt.exists(), "the worktree directory must be gone");
        let listed = std::process::Command::new("git")
            .args(["-C", repo.path().to_string_lossy().as_ref(), "branch"])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&listed.stdout).contains("keepme"),
            "the branch must survive a worktree-only removal"
        );
    }

    /// `git worktree remove --force` deletes everything under the folder,
    /// another filesystem mounted at or inside it included, so a worktree with
    /// one is never handed to it: the refusal names the mount and nothing
    /// there is deleted.
    #[test]
    fn a_worktree_with_a_mount_at_or_inside_it_is_never_removed() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "mounted");
        std::fs::create_dir_all(wt.join("deep/mnt")).unwrap();
        std::fs::write(wt.join("deep/mnt/theirs.txt"), "keep").unwrap();
        std::fs::write(wt.join("ours.txt"), "ours").unwrap();
        {
            let _mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);
            let err = remove_worktree_keep_branch(repo.path(), &wt)
                .expect_err("a worktree with a mount inside it is kept");
            let text = err.to_string();
            assert!(
                text.contains(&wt.join("deep/mnt").display().to_string()),
                "{text}"
            );
            assert!(
                text.contains("another filesystem is mounted inside it"),
                "{text}"
            );
            assert!(text.contains("Unmount it and try again"), "{text}");
        }
        assert!(
            wt.join("deep/mnt/theirs.txt").exists(),
            "nothing on the mount was deleted"
        );
        assert!(wt.join("ours.txt").exists(), "nothing here was deleted");
        assert!(
            worktree_is_registered(repo.path(), &wt),
            "git still lists the worktree"
        );

        let _mounted = crate::agent_folders::mounted_at(&[""]);
        let err = remove_worktree_keep_branch(repo.path(), &wt)
            .expect_err("a worktree that is itself a mount is kept");
        let text = err.to_string();
        assert!(
            text.contains("another filesystem is mounted on it"),
            "{text}"
        );
        assert!(text.contains("Unmount it and try again"), "{text}");
        assert!(wt.join("ours.txt").exists());
    }

    /// A removal refused because nothing says which filesystem the folders are
    /// on names the system as the reason, and says how to check for a mount.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_worktree_whose_mount_cannot_be_told_says_the_system_cannot_tell() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "untold");
        std::fs::write(wt.join("ours.txt"), "keep").unwrap();
        let err = {
            let _untold = crate::agent_folders::mount_untold_at(&[""]);
            remove_worktree_keep_branch(repo.path(), &wt)
                .expect_err("a worktree dux cannot tell about is kept")
        };
        let text = err.to_string();
        assert!(text.contains("was not removed:"), "{text}");
        assert!(text.contains("on this system"), "{text}");
        assert!(
            text.contains("Check for one mounted at or inside it, unmount it, and try again"),
            "{text}"
        );
        assert!(wt.join("ours.txt").exists(), "nothing there was deleted");
        assert!(
            worktree_is_registered(repo.path(), &wt),
            "git still lists the worktree"
        );
    }

    /// A removal refused because dux could not read inside the worktree says
    /// what it ran into, so the user is told to fix that and not to unmount
    /// anything, and nothing there is deleted.
    #[test]
    fn a_worktree_whose_mount_cannot_be_told_says_what_the_search_ran_into() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            eprintln!("SKIPPED: root reads every folder");
            return;
        }
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "closed");
        let closed = wt.join("deep/closed");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::write(wt.join("ours.txt"), "keep").unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let err = remove_worktree_keep_branch(repo.path(), &wt)
            .expect_err("a worktree dux cannot read is kept");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = err.to_string();
        assert!(
            text.contains(&format!(
                "was not removed: dux could not open {}",
                closed.display()
            )),
            "{text}"
        );
        assert!(
            text.contains("so dux cannot tell whether another filesystem is mounted in it"),
            "{text}"
        );
        assert!(text.contains("Fix that and try again"), "{text}");
        assert!(!text.contains("on this system"), "{text}");
        assert!(!text.contains("Unmount"), "{text}");
        assert!(wt.join("ours.txt").exists(), "nothing there was deleted");
        assert!(
            worktree_is_registered(repo.path(), &wt),
            "git still lists the worktree"
        );
    }

    /// A removal git refuses while it still lists the worktree (a lock that a
    /// single `--force` does not override) is tried once more and then
    /// reported as git's own failure: nothing was deleted and the worktree is
    /// still registered, so there is no leftover folder to describe.
    #[test]
    fn a_removal_git_refuses_while_registered_is_retried_once_then_reported() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "locked");
        let locked = std::process::Command::new("git")
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "worktree",
                "lock",
            ])
            .arg(&wt)
            .output()
            .unwrap();
        assert!(locked.status.success());

        let err = remove_worktree_keep_branch(repo.path(), &wt)
            .expect_err("a locked worktree is not removed");
        assert!(err.downcast_ref::<LeftoverWorktreeFolder>().is_none());
        assert!(
            format!("{err:#}").starts_with("git worktree remove failed:"),
            "{err:#}"
        );
        assert!(wt.exists());
        assert!(worktree_is_registered(repo.path(), &wt));
    }

    /// git refuses to delete a branch another worktree has checked out: the
    /// refusal is told, so what git printed is in dux.log once, naming the
    /// repository; the rollback's delete, whose outcome nobody is told, writes
    /// nothing.
    #[test]
    fn a_refused_branch_delete_is_logged_only_when_told() {
        let repo = init_test_repo();
        let _wt = add_worktree(repo.path(), "held");

        let (told, lines) =
            crate::logger::capture_for_test(|| delete_branch_force(repo.path(), "held").unwrap());
        let ((), quiet) = crate::logger::capture_for_test(|| {
            delete_created_branch_best_effort(repo.path(), "held");
        });

        assert!(matches!(told, BranchDeletion::Refused { .. }));
        let logged: Vec<&String> = lines
            .iter()
            .filter(|line| line.contains("error: cannot delete branch"))
            .collect();
        assert_eq!(logged.len(), 1, "{lines:#?}");
        assert!(
            logged[0].contains(&repo.path().display().to_string()),
            "{}",
            logged[0]
        );
        assert!(quiet.is_empty(), "{quiet:#?}");
    }

    /// A refused worktree removal said as `{err:#}`: git's refusal, with a long
    /// lock reason in it, reads tidied and cut, and dux.log gets all of it once.
    #[test]
    fn a_refused_removal_s_text_is_cut_and_its_whole_output_logged_once() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "locked");
        let reason = "r".repeat(crate::command_output::STATUS_OUTPUT_CHARS * 2);
        let locked = std::process::Command::new("git")
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "worktree",
                "lock",
                "--reason",
                &reason,
            ])
            .arg(&wt)
            .output()
            .unwrap();
        assert!(locked.status.success());

        let (shown, lines) = crate::logger::capture_for_test(|| {
            let err = remove_worktree_keep_branch(repo.path(), &wt)
                .expect_err("a locked worktree is not removed");
            let shown = format!("Worktree removal failed: {err:#}");
            let _ = format!("{err:#}");
            shown
        });

        assert!(!shown.contains("fatal:"), "{shown}");
        assert!(
            shown.ends_with("(the full output is in dux.log)"),
            "{shown}"
        );
        let logged: Vec<&String> = lines.iter().filter(|line| line.contains(&reason)).collect();
        assert_eq!(logged.len(), 1, "{lines:#?}");
        assert!(
            logged[0].contains(&wt.display().to_string()),
            "{}",
            logged[0]
        );
    }

    #[test]
    fn a_leftover_folder_names_the_path_once_with_what_is_left_beside_it() {
        let mut leftover = LeftoverWorktreeFolder {
            path: std::path::PathBuf::from("/work/wt-feat"),
            leftovers: vec![".astro/collections".to_string(), "dist".to_string()],
            more: 3,
            git_error: "error: failed to delete '/work/wt-feat': Directory not empty".to_string(),
            kept_branches: vec![KeptBranch {
                name: "feat".to_string(),
                oid: Some("abc".to_string()),
                provenance: None,
            }],
            gone_branches: Vec::new(),
            unchecked_branches: Vec::new(),
            in_manager: true,
        };
        assert_eq!(
            leftover.to_string(),
            "Something kept writing into /work/wt-feat (.astro/collections, dist and 3 more), \
             so the folder is still there. Stop it, then delete the folder from the project's \
             worktree manager. Branch feat was kept because the folder is still on disk; the \
             worktree manager can delete it with the folder."
        );
        leftover.leftovers.clear();
        leftover.more = 0;
        leftover.in_manager = false;
        leftover.kept_branches.push(KeptBranch {
            name: "feat-old".to_string(),
            oid: Some("def".to_string()),
            provenance: None,
        });
        leftover.gone_branches.push("gone".to_string());
        assert_eq!(
            leftover.to_string(),
            "Something kept writing into /work/wt-feat, so the folder is still there. \
             Stop it, then delete the folder yourself. Branches feat and feat-old were kept \
             because the folder is still on disk; delete them with git branch -D once the \
             folder is gone. Branch gone was already gone."
        );
    }

    /// A branch git could not be asked about is never reported as gone: it is
    /// kept, with no commit, and the message says why and how to finish.
    #[test]
    fn a_branch_git_cannot_check_is_kept_rather_than_called_gone() {
        let leftover = LeftoverWorktreeFolder {
            path: std::path::PathBuf::from("/work/wt-feat"),
            leftovers: Vec::new(),
            more: 0,
            git_error: String::new(),
            kept_branches: vec![KeptBranch {
                name: "feat".to_string(),
                oid: None,
                provenance: None,
            }],
            gone_branches: Vec::new(),
            unchecked_branches: vec![("feat".to_string(), "fatal: bad object".to_string())],
            in_manager: true,
        };
        assert_eq!(
            leftover.to_string(),
            "Something kept writing into /work/wt-feat, so the folder is still there. Stop it, \
             then delete the folder from the project's worktree manager. Git could not check \
             branch feat, so it was kept; delete it with git branch -D 'feat' once the folder is \
             gone."
        );
        let not_a_repo = tempfile::tempdir().unwrap();
        assert!(resolve_branch_oid(not_a_repo.path(), "feat").is_err());
    }

    /// The real removal, with git unable to read the repository's refs once
    /// it has let go of the worktree (a corrupt `packed-refs`): the branch is
    /// kept with no commit and said to be unchecked, never "already gone".
    #[test]
    fn a_removal_git_cannot_check_the_branch_of_keeps_it_unchecked() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "leftover");
        run_git(
            repo.path(),
            &["worktree", "remove", "--force", wt.to_str().unwrap()],
        );
        std::fs::create_dir_all(wt.join(".astro")).unwrap();
        run_git(repo.path(), &["pack-refs", "--all"]);
        let packed = repo.path().join(".git/packed-refs");
        let mut refs = std::fs::read_to_string(&packed).unwrap();
        refs.push_str("not a ref line\n");
        std::fs::write(&packed, refs).unwrap();

        let err = remove_worktree(repo.path(), &wt, "leftover", None)
            .expect_err("the folder is left over");
        let leftover = err
            .downcast_ref::<LeftoverWorktreeFolder>()
            .expect("the leftover error");
        assert_eq!(leftover.gone_branches, Vec::<String>::new());
        assert_eq!(
            leftover.kept_branches,
            [KeptBranch {
                name: "leftover".to_string(),
                oid: None,
                provenance: None,
            }]
        );
        assert_eq!(leftover.unchecked_branches.len(), 1);
    }

    /// A kept branch goes only while it still points where it did when its
    /// folder was left behind; one that moved, vanished or is checked out
    /// elsewhere is reported as that and kept. A dash-leading name is a ref.
    #[test]
    fn a_kept_branch_is_deleted_only_while_it_points_where_it_did() {
        let repo = init_test_repo();
        let head = head_commit(repo.path()).unwrap();
        run_git(repo.path(), &["update-ref", "refs/heads/--force", &head]);
        run_git(repo.path(), &["update-ref", "refs/heads/moved", &head]);
        let kept = |name: &str| KeptBranch {
            name: name.to_string(),
            oid: Some(head.clone()),
            provenance: None,
        };
        assert_eq!(
            delete_kept_branch(repo.path(), &kept("--force")).unwrap(),
            KeptBranchDeletion::Deleted
        );
        assert_eq!(resolve_branch_oid(repo.path(), "--force").unwrap(), None);
        assert_eq!(
            delete_kept_branch(repo.path(), &kept("--force")).unwrap(),
            KeptBranchDeletion::AlreadyGone
        );
        std::fs::write(repo.path().join("next.txt"), "x").unwrap();
        run_git(repo.path(), &["add", "next.txt"]);
        run_git(repo.path(), &["commit", "-m", "next"]);
        let next = head_commit(repo.path()).unwrap();
        run_git(repo.path(), &["update-ref", "refs/heads/moved", &next]);
        assert_eq!(
            delete_kept_branch(repo.path(), &kept("moved")).unwrap(),
            KeptBranchDeletion::Moved
        );
        assert_eq!(
            resolve_branch_oid(repo.path(), "moved").unwrap(),
            Some(next.clone())
        );
        let wt = add_worktree(repo.path(), "held");
        let checked_out = KeptBranch {
            name: "held".to_string(),
            oid: Some(next),
            provenance: None,
        };
        assert!(matches!(
            delete_kept_branch(repo.path(), &checked_out).unwrap(),
            KeptBranchDeletion::Refused { reason } if reason.contains("checked out")
        ));
        assert!(wt.exists());
        assert!(resolve_branch_oid(repo.path(), "held").unwrap().is_some());
    }

    /// A branch git refuses to delete is told with git's reason, and what git
    /// printed is in dux.log, which the refusal's status points to.
    #[test]
    fn a_kept_branch_git_refuses_to_delete_logs_what_git_printed() {
        let repo = init_test_repo();
        let head = head_commit(repo.path()).unwrap();
        run_git(repo.path(), &["update-ref", "refs/heads/stuck", &head]);
        std::fs::write(repo.path().join(".git/refs/heads/stuck.lock"), "").unwrap();
        let stuck = KeptBranch {
            name: "stuck".to_string(),
            oid: Some(head),
            provenance: None,
        };

        let (deletion, lines) =
            crate::logger::capture_for_test(|| delete_kept_branch(repo.path(), &stuck).unwrap());

        let KeptBranchDeletion::Refused { reason } = deletion else {
            panic!("git cannot lock the ref");
        };
        assert!(reason.contains("cannot lock ref"), "{reason}");
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("stuck.lock"), "{}", lines[0]);
        assert!(
            lines[0].contains(&repo.path().display().to_string()),
            "{}",
            lines[0]
        );
    }

    /// Once git has dropped the registration and only the folder is left, the
    /// error is the leftover one, naming what is in it, and git lists nothing
    /// for the path any more. dux deletes none of it.
    #[test]
    fn a_folder_git_has_let_go_of_is_reported_as_a_leftover() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "leftover");
        // What a failed removal leaves: git's registration gone, the folder
        // there with whatever was written into it during the removal.
        let pruned = std::process::Command::new("git")
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "worktree",
                "remove",
                "--force",
            ])
            .arg(&wt)
            .output()
            .unwrap();
        assert!(pruned.status.success());
        std::fs::create_dir_all(wt.join(".astro/collections")).unwrap();

        let err = remove_worktree(repo.path(), &wt, "leftover", None)
            .expect_err("git cannot remove a folder it no longer lists");
        let leftover = err
            .downcast_ref::<LeftoverWorktreeFolder>()
            .expect("the leftover error");
        assert_eq!(leftover.leftovers, vec![".astro/collections".to_string()]);
        let names: Vec<&str> = leftover
            .kept_branches
            .iter()
            .map(|kept| kept.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["leftover"],
            "the folder still holds the branch's files, so the branch is kept"
        );
        assert_eq!(
            leftover.kept_branches[0].oid,
            resolve_branch_oid(repo.path(), "leftover").unwrap(),
            "the kept branch is recorded at the commit it points at"
        );
        assert!(
            wt.join(".astro/collections").exists(),
            "dux deleted nothing itself"
        );
        assert!(!worktree_is_registered(repo.path(), &wt));
    }

    /// Removing a worktree whose directory is already gone must forget THAT
    /// registration only. A bare `git worktree prune` is repository-wide: a
    /// sibling whose directory is briefly unreachable (a mount that is down, a
    /// folder moved away for a moment) loses its registration too, and once
    /// the folder is back `git status` in it says "not a git repository".
    ///
    /// The fallback runs when `git worktree remove` fails on a directory that
    /// is not there: measured on git 2.53, a missing but registered worktree
    /// is removed cleanly, while one git no longer knows ("is not a working
    /// tree", the registration having gone with an earlier removal that
    /// failed part-way) fails, and that failure must not prune everything.
    #[test]
    fn removing_a_vanished_worktree_leaves_an_unreachable_sibling_registered() {
        let repo = init_test_repo();
        let gone = repo.path().join("never-registered");
        let sibling = add_worktree(repo.path(), "sibling");
        let away = repo.path().join("sibling-away");
        std::fs::rename(&sibling, &away).unwrap();

        remove_worktree_keep_branch(repo.path(), &gone).unwrap();

        std::fs::rename(&away, &sibling).unwrap();
        let status = std::process::Command::new("git")
            .args([
                "-C",
                sibling.to_string_lossy().as_ref(),
                "status",
                "--porcelain",
            ])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "the sibling worktree must still be a working copy: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        let listed = std::process::Command::new("git")
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "worktree",
                "list",
                "--porcelain",
                "-z",
            ])
            .output()
            .unwrap();
        let registrations = parse_worktree_registrations(&listed.stdout);
        assert!(
            !registrations
                .iter()
                .any(|r| same_worktree_path(&r.path, &gone)),
            "the vanished worktree's own registration is forgotten"
        );
    }

    /// The leftover-folder path (git let go of the worktree, something kept
    /// writing into its folder) must not touch any other registration either:
    /// it forgets nothing repository-wide, so a sibling whose folder is
    /// briefly unreachable at that moment is still a working copy afterwards.
    #[test]
    fn a_leftover_folder_leaves_an_unreachable_sibling_registered() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "leftover-sibling");
        let sibling = add_worktree(repo.path(), "unreachable");
        // What a half-finished removal leaves: no registration, a folder.
        let removed = std::process::Command::new("git")
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "worktree",
                "remove",
                "--force",
            ])
            .arg(&wt)
            .output()
            .unwrap();
        assert!(removed.status.success());
        std::fs::create_dir_all(wt.join(".astro/collections")).unwrap();
        let away = repo.path().join("unreachable-away");
        std::fs::rename(&sibling, &away).unwrap();

        let err =
            remove_worktree_keep_branch(repo.path(), &wt).expect_err("the folder is left over");
        assert!(err.downcast_ref::<LeftoverWorktreeFolder>().is_some());

        std::fs::rename(&away, &sibling).unwrap();
        let status = std::process::Command::new("git")
            .args([
                "-C",
                sibling.to_string_lossy().as_ref(),
                "status",
                "--porcelain",
            ])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "the sibling worktree must still be a working copy: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    /// A worktree with uncommitted work is force-removed by git, so the manager
    /// warns first. That warning is only as good as this predicate.
    #[test]
    fn worktree_is_dirty_distinguishes_a_clean_worktree_from_a_dirty_one() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "dirtycheck");
        assert!(
            !worktree_is_dirty(&wt).unwrap(),
            "a freshly created worktree is clean"
        );
        // An UNTRACKED file counts: `git worktree remove --force` deletes it
        // with the directory and it exists in no commit anywhere, so it is the
        // most unrecoverable thing in there.
        std::fs::write(wt.join("scratch.txt"), "work in progress").unwrap();
        assert!(
            worktree_is_dirty(&wt).unwrap(),
            "an untracked file must read as dirty"
        );
    }

    /// A `git status` for the dirtiness check that does not answer is stopped at
    /// a bound and reported with the folder, as the uncommitted count's is: the
    /// manager's list must not be held by one wedged worktree.
    #[test]
    fn worktree_is_dirty_stops_a_git_that_does_not_answer() {
        let repo = repo_whose_status_hangs();
        let cap = std::time::Duration::from_millis(500);
        let started = std::time::Instant::now();
        let err = worktree_is_dirty_within(repo.path(), cap)
            .expect_err("a git that does not answer is a failed check");
        assert!(
            started.elapsed() < cap + std::time::Duration::from_millis(1500),
            "the check must return close to its cap, took {:?}",
            started.elapsed()
        );
        let message = format!("{err:#}");
        assert!(
            message.contains(&repo.path().display().to_string()),
            "the failure must name the folder: {message}"
        );
        assert!(
            message.contains("timed out"),
            "the failure must say it did not answer: {message}"
        );
    }

    /// Asking for a committed file's size stops a git that does not answer, at
    /// its bound, and says which path it was asking about. The read of a
    /// committed file's first bytes asks this first, so that read is bounded
    /// from its first git call.
    #[test]
    fn blob_size_at_head_stops_a_git_that_does_not_answer() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "blob-size");
        std::fs::write(wt.join("committed.txt"), "committed").unwrap();
        let git = worktree_git(&wt);
        git(&["add", "committed.txt"]);
        git(&["commit", "-q", "-m", "committed"]);

        let started = std::time::Instant::now();
        let err = blob_size_at_head_within(&wt, "committed.txt", std::time::Duration::ZERO)
            .expect_err("no git answers in no time");
        let took = started.elapsed();

        assert!(
            took < std::time::Duration::from_secs(10),
            "the ask was not stopped, it took {took:?}"
        );
        let message = format!("{err:#}");
        assert!(message.contains("committed.txt"), "{message}");
        assert!(message.contains("did not answer"), "{message}");
    }

    /// Every kind of uncommitted file the delete dialog warns about counts
    /// once (a rename too, though git prints two paths for it), and an ignored
    /// file does not count, since it is not work anyone expects to keep.
    #[test]
    fn uncommitted_file_count_counts_each_uncommitted_file_once() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "filecount");
        let git = worktree_git(&wt);
        for name in ["modified", "staged", "deleted", "moved"] {
            std::fs::write(wt.join(name), name).unwrap();
        }
        std::fs::write(wt.join(".gitignore"), "*.log\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "files"]);
        assert_eq!(uncommitted_file_count(&wt).unwrap(), 0, "a clean worktree");

        std::fs::write(wt.join("modified"), "changed").unwrap();
        std::fs::write(wt.join("staged"), "changed").unwrap();
        git(&["add", "staged"]);
        std::fs::remove_file(wt.join("deleted")).unwrap();
        git(&["mv", "moved", "renamed"]);
        std::fs::create_dir_all(wt.join("new/deep")).unwrap();
        std::fs::write(wt.join("new/deep/untracked"), "x").unwrap();
        std::fs::write(wt.join("new/other"), "x").unwrap();
        std::fs::write(wt.join("debug.log"), "ignored").unwrap();
        // modified, staged, deleted, renamed (once) and the two untracked
        // files, each listed on its own rather than as their folder.
        assert_eq!(uncommitted_file_count(&wt).unwrap(), 6);
    }

    /// Config that would change git status's records (renames off, untracked
    /// files hidden) changes nothing about the count.
    #[test]
    fn uncommitted_file_count_ignores_status_config() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "statusconfig");
        let git = worktree_git(&wt);
        std::fs::write(wt.join("moved"), "x").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "one"]);
        git(&["mv", "moved", "renamed"]);
        std::fs::create_dir_all(wt.join("dir")).unwrap();
        std::fs::write(wt.join("dir/a"), "x").unwrap();
        std::fs::write(wt.join("dir/b"), "x").unwrap();
        git(&["config", "status.renames", "false"]);
        git(&["config", "diff.renames", "false"]);
        git(&["config", "status.showUntrackedFiles", "no"]);
        assert_eq!(uncommitted_file_count(&wt).unwrap(), 3);
    }

    /// The number the copy box names is the number of files the copy carries: it
    /// leaves out a submodule's changes, which the whole-checkout count includes,
    /// and counts a deletion the copy makes.
    #[test]
    fn the_files_to_copy_are_counted_as_the_copy_carries_them() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("kept"), "x").unwrap();
        run_git(repo.path(), &["add", "kept"]);
        run_git(repo.path(), &["commit", "-m", "kept"]);
        assert_eq!(uncommitted_files_to_copy(repo.path()).unwrap(), 0);

        test_support::add_dirty_submodule(repo.path());
        assert_eq!(
            uncommitted_file_count(repo.path()).unwrap(),
            1,
            "the checkout holds a submodule change"
        );
        assert_eq!(
            uncommitted_files_to_copy(repo.path()).unwrap(),
            0,
            "the copy carries none of it"
        );

        std::fs::remove_file(repo.path().join("kept")).unwrap();
        std::fs::write(repo.path().join("new.txt"), "x").unwrap();
        std::fs::write(repo.path().join("other.txt"), "x").unwrap();
        assert_eq!(
            uncommitted_files_to_copy(repo.path()).unwrap(),
            3,
            "a deletion and two new files"
        );
        assert_eq!(
            uncommitted_files_to_copy(&repo.path().join("not-there")).unwrap(),
            0,
            "a missing folder carries nothing"
        );
    }

    /// The copy carries files and deletions; a submodule's own changes are not its to carry,
    /// though they make the checkout dirty.
    #[test]
    fn the_copy_carries_a_change_only_when_a_file_or_a_deletion_is_in_it() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("kept"), "x").unwrap();
        run_git(repo.path(), &["add", "kept"]);
        run_git(repo.path(), &["commit", "-m", "kept"]);
        assert!(!uncommitted_changes_to_copy(repo.path()).unwrap());

        test_support::add_dirty_submodule(repo.path());
        assert_eq!(uncommitted_file_count(repo.path()).unwrap(), 1);
        assert!(
            !uncommitted_changes_to_copy(repo.path()).unwrap(),
            "a dirty submodule is the only change, and the copy skips it"
        );

        std::fs::remove_file(repo.path().join("kept")).unwrap();
        assert!(
            uncommitted_changes_to_copy(repo.path()).unwrap(),
            "a deleted file is carried"
        );
        std::fs::write(repo.path().join("kept"), "x").unwrap();
        std::fs::write(repo.path().join("new.txt"), "x").unwrap();
        assert!(
            uncommitted_changes_to_copy(repo.path()).unwrap(),
            "a new file is carried"
        );
    }

    /// A worktree folder that is gone holds nothing a delete could lose.
    #[test]
    fn uncommitted_file_count_of_a_missing_worktree_is_zero() {
        let repo = init_test_repo();
        assert_eq!(
            uncommitted_file_count(&repo.path().join("not-there")).unwrap(),
            0
        );
    }

    /// A `git status` that does not answer in time is stopped and reported
    /// as "git timed out", the reason the dialogs and the command line print
    /// as "dux could not look", never waited on. The fsmonitor hook is what
    /// `git status` runs first; one that sleeps stands in for a wedged
    /// filesystem. The hook is git's own child: it must go down with git, or
    /// it outlives the cap and holds git's stderr open past it.
    #[test]
    fn uncommitted_file_count_stops_a_git_that_does_not_answer() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "wedged");
        let hook = repo.path().join("slow-fsmonitor");
        let hook_pid = repo.path().join("slow-fsmonitor.pid");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n",
                hook_pid.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        worktree_git(&wt)(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
        let cap = std::time::Duration::from_millis(500);
        let started = std::time::Instant::now();
        let err = uncommitted_file_count_within(&wt, cap)
            .expect_err("a git that does not answer is a failed count");
        let took = started.elapsed();
        assert_eq!(unpushed_count_failure_reason(&err), "git timed out");
        // Well short of the cap plus the reader drain floor, which is what a
        // surviving hook holding the pipe costs.
        assert!(
            took < cap + std::time::Duration::from_millis(1500),
            "the count must return close to its cap, took {took:?}"
        );
        let pid: u32 = std::fs::read_to_string(&hook_pid)
            .expect("git ran the fsmonitor hook")
            .trim()
            .parse()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::file_drop::process_can_answer(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the fsmonitor hook outlived the stopped git"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// The fsmonitor hook is run by every `git status`, twice when it fails the first
    /// protocol and git tries the older one; this one logs each run and lets the first two
    /// through at once, so one status is two log lines, and the later runs sleep, so a
    /// second status shows as more lines and as a wait.
    fn status_counting_hook(repo: &Path, later_runs_sleep: u32) -> PathBuf {
        let hook = repo.join("counting-fsmonitor");
        let runs = repo.join("fsmonitor-runs");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\nif [ \"$(wc -l < '{runs}' 2>/dev/null || echo 0)\" -ge 2 ]; then echo run >> '{runs}'; exec sleep {later_runs_sleep}; fi\necho run >> '{runs}'\nexit 1\n",
                runs = runs.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        run_git(repo, &["config", "core.fsmonitor", hook.to_str().unwrap()]);
        runs
    }

    /// The answer to "would the copy carry anything" runs one `git status`, and that one
    /// has a time limit.
    #[test]
    fn the_copy_question_runs_one_bounded_git_status() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("new.txt"), "x").unwrap();
        let runs = status_counting_hook(repo.path(), 4);
        let started = std::time::Instant::now();
        assert!(uncommitted_changes_to_copy(repo.path()).unwrap());
        assert!(
            std::fs::read_to_string(&runs).unwrap().lines().count() <= 2,
            "one status answers it"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(3));

        let wedged = init_test_repo();
        std::fs::write(wedged.path().join("new.txt"), "x").unwrap();
        let hook = wedged.path().join("wedged-fsmonitor");
        std::fs::write(&hook, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        run_git(
            wedged.path(),
            &["config", "core.fsmonitor", hook.to_str().unwrap()],
        );
        let cap = std::time::Duration::from_millis(500);
        let started = std::time::Instant::now();
        let err = uncommitted_files_to_copy_within(wedged.path(), cap)
            .expect_err("a git that does not answer is a failed look");
        assert_eq!(unpushed_count_failure_reason(&err), "git timed out");
        assert!(started.elapsed() < cap + std::time::Duration::from_millis(1500));
    }

    /// A folder that is no repository is a failure to check, never a clean
    /// answer.
    #[test]
    fn uncommitted_file_count_fails_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert!(uncommitted_file_count(dir.path()).is_err());
    }

    /// Deleting an agent whose branch dux created removes the LOCAL branch and
    /// nothing else. A PR agent's branch tracks a branch on origin, and the
    /// pull request itself lives there, so the remote-tracking ref (and the
    /// remote it stands for) must come through untouched.
    #[test]
    fn remove_worktree_deletes_the_local_branch_and_leaves_the_remote_alone() {
        let origin = init_test_repo();
        let repo = init_test_repo();
        run_git(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                origin.path().to_string_lossy().as_ref(),
            ],
        );
        run_git(repo.path(), &["fetch", "origin"]);
        let head = String::from_utf8_lossy(
            &test_support::git_command()
                .args([
                    "-C",
                    origin.path().to_string_lossy().as_ref(),
                    "rev-parse",
                    "HEAD",
                ])
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        run_git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/pr-head", &head],
        );
        let wt = add_worktree(repo.path(), "pr-head");

        remove_worktree(repo.path(), &wt, "pr-head", Some("pr-head")).unwrap();

        assert!(
            !local_branch_exists(repo.path(), "pr-head"),
            "the local branch dux made is dux's to delete"
        );
        assert!(
            ref_exists(repo.path(), "refs/remotes/origin/pr-head"),
            "nothing dux does on delete may reach the remote's branch"
        );
    }

    #[test]
    fn remove_worktree_deletes_a_branch_whose_name_looks_like_an_option() {
        let repo = init_test_repo();
        // `git branch` refuses to create a dash-leading name, but plumbing does
        // not, and such a ref is what dux would then be asked to clean up.
        run_git(repo.path(), &["update-ref", "refs/heads/--delete", "HEAD"]);
        let result =
            remove_worktree(repo.path(), &repo.path().join("gone"), "--delete", None).unwrap();
        assert_eq!(
            result.branch,
            BranchDeletion::Deleted,
            "the branch should have been deleted, not read as the --delete flag"
        );
        let listed = std::process::Command::new("git")
            .args(["-C", repo.path().to_string_lossy().as_ref(), "branch"])
            .output()
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&listed.stdout).contains("--delete"),
            "the ref should be gone"
        );
    }

    // ── unpushed_commit_count ────────────────────────────────

    #[test]
    fn a_count_failure_reason_prefers_gits_fatal_line() {
        let said = |output: &str| {
            unpushed_count_failure_reason(
                &crate::command_output::CommandFailed::new(
                    "git rev-list failed",
                    Path::new("/some/repo"),
                    output,
                )
                .into(),
            )
        };
        assert_eq!(
            said("hint: look here\nfatal: bad revision 'x'.\nmore"),
            "bad revision 'x'"
        );
        assert_eq!(
            said("hint: look here\nerror: object file is empty\nfatal: then this"),
            "object file is empty"
        );
        assert_eq!(
            unpushed_count_failure_reason(&anyhow!(
                "git could not be run: No such file or directory."
            )),
            "git could not be run: No such file or directory"
        );
    }

    /// Commit an empty change on `branch` (creating it from HEAD the first
    /// time), so a test can put a known number of commits on it.
    fn commit_on_branch(repo: &Path, branch: &str, message: &str) {
        run_git(repo, &["commit", "--allow-empty", "-m", message]);
        // The commit landed on HEAD's branch; point `branch` at it. Done with
        // plumbing so an option-looking branch name can be created at all,
        // which `git branch` refuses.
        run_git(
            repo,
            &["update-ref", &format!("refs/heads/{branch}"), "HEAD"],
        );
    }

    #[test]
    fn unpushed_commit_count_counts_everything_when_there_is_no_remote() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "feature", "one");
        // One `init` commit plus the one above, and no remote-tracking ref
        // anywhere, so none of it has been pushed.
        assert_eq!(
            unpushed_commit_count(repo.path(), &["feature"])
                .unwrap()
                .count,
            2
        );
    }

    #[test]
    fn unpushed_commit_count_is_zero_for_a_fully_pushed_branch() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "feature", "one");
        run_git(
            repo.path(),
            &[
                "update-ref",
                "refs/remotes/origin/feature",
                "refs/heads/feature",
            ],
        );
        assert_eq!(
            unpushed_commit_count(repo.path(), &["feature"])
                .unwrap()
                .count,
            0
        );
    }

    #[test]
    fn unpushed_commit_count_counts_only_what_no_remote_ref_reaches() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "feature", "one");
        run_git(
            repo.path(),
            &[
                "update-ref",
                "refs/remotes/origin/feature",
                "refs/heads/feature",
            ],
        );
        commit_on_branch(repo.path(), "feature", "two");
        commit_on_branch(repo.path(), "feature", "three");
        assert_eq!(
            unpushed_commit_count(repo.path(), &["feature"])
                .unwrap()
                .count,
            2
        );
    }

    /// A remote-tracking ref of ANY remote counts as pushed, not just the one
    /// the branch happens to track: `--not --remotes` spans `refs/remotes/`.
    #[test]
    fn unpushed_commit_count_accepts_a_ref_from_any_remote() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "feature", "one");
        run_git(
            repo.path(),
            &[
                "update-ref",
                "refs/remotes/fork/whatever",
                "refs/heads/feature",
            ],
        );
        assert_eq!(
            unpushed_commit_count(repo.path(), &["feature"])
                .unwrap()
                .count,
            0
        );
    }

    /// Without the fully-qualified `refs/heads/` form, `git rev-list --count
    /// --all` would be read as a flag and print the count for every ref in the
    /// repository instead of failing. The count here must be the branch's own.
    #[test]
    fn unpushed_commit_count_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        // `git branch` refuses a dash-leading name but plumbing does not, and
        // such a ref is exactly what dux would then be asked about.
        commit_on_branch(repo.path(), "--all", "one");
        assert_eq!(
            unpushed_commit_count(repo.path(), &["--all"])
                .unwrap()
                .count,
            2
        );
    }

    /// A drifted agent's delete removes two branches, so the dialog's number
    /// has to cover both: what is only on the birth branch AND what is only on
    /// the branch the worktree moved onto, with the history they share counted
    /// once.
    #[test]
    fn unpushed_commit_count_unions_several_branches() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "born-here", "one");
        run_git(
            repo.path(),
            &[
                "update-ref",
                "refs/remotes/origin/born-here",
                "refs/heads/born-here",
            ],
        );
        commit_on_branch(repo.path(), "born-here", "two");
        commit_on_branch(repo.path(), "drifted", "three");
        assert_eq!(
            unpushed_commit_count(repo.path(), &["born-here"])
                .unwrap()
                .count,
            1
        );
        assert_eq!(
            unpushed_commit_count(repo.path(), &["drifted"])
                .unwrap()
                .count,
            2,
            "`drifted` sits on top of `born-here`, so it reaches both commits"
        );
        assert_eq!(
            unpushed_commit_count(repo.path(), &["born-here", "drifted"])
                .unwrap()
                .count,
            2,
            "the union counts the commit both branches reach once"
        );
    }

    /// The count alone cannot tell "12 commits you forgot to push" from "your
    /// whole history, because there is nowhere to push it", so the answer says
    /// which repository it came from and the surfaces word themselves on it.
    #[test]
    fn unpushed_commit_count_says_whether_there_are_remote_refs_at_all() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "feature", "one");
        assert!(
            !unpushed_commit_count(repo.path(), &["feature"])
                .unwrap()
                .has_remote_refs,
            "a repository with no remote-tracking refs excludes nothing"
        );
        run_git(
            repo.path(),
            &[
                "update-ref",
                "refs/remotes/origin/main",
                "refs/heads/feature",
            ],
        );
        assert!(
            unpushed_commit_count(repo.path(), &["feature"])
                .unwrap()
                .has_remote_refs,
            "one remote-tracking ref anywhere is enough for the count to mean \
             what it says"
        );
    }

    /// Nothing would be deleted, so nothing is at risk, and the caller gets a
    /// number rather than git's complaint about an empty revision list.
    #[test]
    fn unpushed_commit_count_of_no_branches_is_zero() {
        let repo = init_test_repo();
        assert_eq!(unpushed_commit_count(repo.path(), &[]).unwrap().count, 0);
    }

    #[test]
    fn unpushed_commit_count_fails_for_a_branch_that_does_not_exist() {
        let repo = init_test_repo();
        let result = unpushed_commit_count(repo.path(), &["nope"]);
        assert!(result.is_err(), "expected an error: {result:?}");
    }

    // ── commits_missing_from ─────────────────────────────────

    #[test]
    fn commits_missing_from_counts_what_one_branch_has_and_the_other_lacks() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "copy"]);
        commit_on_branch(repo.path(), "busy", "one");
        commit_on_branch(repo.path(), "busy", "two");
        assert_eq!(
            commits_missing_from(repo.path(), "busy", "copy").unwrap(),
            2
        );
        assert_eq!(
            commits_missing_from(repo.path(), "copy", "busy").unwrap(),
            0,
            "the copy has nothing the busy branch lacks"
        );
    }

    #[test]
    fn commits_missing_from_fails_for_a_branch_that_does_not_exist() {
        let repo = init_test_repo();
        let result = commits_missing_from(repo.path(), "nope", "main");
        assert!(result.is_err(), "expected an error: {result:?}");
    }

    /// Without the fully-qualified `refs/heads/` form, `--all` in either slot
    /// would be read as a flag and count (or exclude) every commit of every
    /// ref. The count here must be the branch's own.
    #[test]
    fn commits_missing_from_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "copy"]);
        // A commit only `elsewhere` reaches, which `--all` read as a flag
        // would count.
        commit_on_branch(repo.path(), "elsewhere", "unrelated");
        run_git(repo.path(), &["reset", "--hard", "refs/heads/copy"]);
        commit_on_branch(repo.path(), "--all", "one");
        assert_eq!(
            commits_missing_from(repo.path(), "--all", "copy").unwrap(),
            1
        );
        assert_eq!(
            commits_missing_from(repo.path(), "copy", "--all").unwrap(),
            0
        );
    }

    // ── worktree_holding_branch ──────────────────────────────

    /// A repository with a `feature` branch two commits past `main`, checked
    /// out in a linked worktree. Returns the repo, the worktree's parent (kept
    /// alive by the caller) and the worktree itself.
    fn repo_with_feature_worktree() -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
        let repo = init_test_repo();
        let holder_root = tempfile::tempdir().unwrap();
        // The real path, the one git lists the worktree by (macOS reaches the
        // temp folder through a symlink).
        let holder = holder_root.path().canonicalize().unwrap().join("holder");
        run_git(
            repo.path(),
            &[
                "worktree",
                "add",
                "-b",
                "feature",
                holder.to_string_lossy().as_ref(),
            ],
        );
        for n in ["one", "two"] {
            std::fs::write(holder.join(n), n).unwrap();
            run_git(&holder, &["add", "--", n]);
            run_git(&holder, &["commit", "-m", n]);
        }
        (repo, holder_root, holder)
    }

    /// Start a rebase in `worktree` that stops on its first step. The exec
    /// runs through `sh`, and `exit 1` is a shell builtin, so nothing else is
    /// spawned.
    fn start_a_stopped_rebase(worktree: &Path) {
        let out = test_support::git_command()
            .args(["rebase", "--exec", "exit 1", "HEAD~1"])
            .current_dir(worktree)
            .output()
            .unwrap();
        assert!(!out.status.success(), "the rebase must stop part-way");
    }

    /// Whether git itself refuses to check `branch` out in one more worktree,
    /// which is the question the helper exists to answer before git does.
    fn git_refuses_another_checkout(repo: &Path, branch: &str) -> bool {
        let spare_root = tempfile::tempdir().unwrap();
        let spare = spare_root.path().join("spare");
        let out = test_support::git_command()
            .args(["worktree", "add"])
            .arg(&spare)
            .args(["--", branch])
            .current_dir(repo)
            .output()
            .unwrap();
        if out.status.success() {
            run_git(
                repo,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    spare.to_string_lossy().as_ref(),
                ],
            );
            return false;
        }
        String::from_utf8_lossy(&out.stderr).contains("is already used by worktree")
    }

    #[test]
    fn worktree_holding_branch_finds_a_linked_worktree_on_the_branch() {
        let (repo, _root, holder) = repo_with_feature_worktree();
        let found = worktree_holding_branch(repo.path(), "feature")
            .unwrap()
            .expect("the linked worktree has it checked out");
        assert_eq!(found.worktree.path, holder);
        assert!(!found.is_project_folder);
    }

    #[test]
    fn worktree_holding_branch_finds_the_project_folder() {
        let repo = init_test_repo();
        let found = worktree_holding_branch(repo.path(), "main")
            .unwrap()
            .expect("the project folder has main checked out");
        assert!(
            found.is_project_folder,
            "the repository's own folder is the project folder"
        );
    }

    #[test]
    fn worktree_holding_branch_finds_nothing_for_a_branch_checked_out_nowhere() {
        let (repo, _root, _holder) = repo_with_feature_worktree();
        run_git(repo.path(), &["branch", "--", "idle"]);
        assert!(
            worktree_holding_branch(repo.path(), "idle")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn worktree_holding_branch_finds_a_worktree_rebasing_the_branch() {
        let (repo, _root, holder) = repo_with_feature_worktree();
        start_a_stopped_rebase(&holder);
        let listed = list_worktrees(repo.path()).unwrap();
        let entry = listed.iter().find(|w| w.path == holder).unwrap();
        assert!(
            entry.detached && entry.branch_name.is_none(),
            "a rebasing worktree lists no branch: {entry:?}"
        );
        assert!(
            git_refuses_another_checkout(repo.path(), "feature"),
            "git still reserves the branch mid-rebase"
        );
        let found = worktree_holding_branch(repo.path(), "feature")
            .unwrap()
            .expect("the rebasing worktree holds the branch");
        assert_eq!(found.worktree.path, holder);
    }

    #[test]
    fn worktree_holding_branch_finds_a_worktree_bisecting_from_the_branch() {
        let (repo, _root, holder) = repo_with_feature_worktree();
        run_git(&holder, &["bisect", "start", "HEAD", "HEAD~2"]);
        let listed = list_worktrees(repo.path()).unwrap();
        let entry = listed.iter().find(|w| w.path == holder).unwrap();
        assert!(
            entry.detached && entry.branch_name.is_none(),
            "a bisecting worktree lists no branch: {entry:?}"
        );
        assert!(
            git_refuses_another_checkout(repo.path(), "feature"),
            "git still reserves the branch mid-bisect"
        );
        let found = worktree_holding_branch(repo.path(), "feature")
            .unwrap()
            .expect("the bisecting worktree holds the branch");
        assert_eq!(found.worktree.path, holder);
    }

    #[test]
    fn worktree_holding_branch_finds_a_worktree_whose_folder_is_gone() {
        let (repo, _root, holder) = repo_with_feature_worktree();
        std::fs::remove_dir_all(&holder).unwrap();
        assert!(
            git_refuses_another_checkout(repo.path(), "feature"),
            "git reserves the branch until the worktree is pruned"
        );
        let found = worktree_holding_branch(repo.path(), "feature")
            .unwrap()
            .expect("the vanished worktree still holds the branch");
        assert_eq!(found.worktree.path, holder);
    }

    /// A rebase in a worktree whose folder is gone is still recorded in the
    /// repository's own administrative directory, so the reservation is read
    /// from there rather than through the missing folder.
    #[test]
    fn worktree_holding_branch_finds_a_rebase_in_a_worktree_whose_folder_is_gone() {
        let (repo, _root, holder) = repo_with_feature_worktree();
        start_a_stopped_rebase(&holder);
        std::fs::remove_dir_all(&holder).unwrap();
        assert!(git_refuses_another_checkout(repo.path(), "feature"));
        let found = worktree_holding_branch(repo.path(), "feature")
            .unwrap()
            .expect("the vanished rebasing worktree still holds the branch");
        assert_eq!(found.worktree.path, holder);
    }

    #[test]
    fn worktree_holding_branch_fails_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert!(worktree_holding_branch(dir.path(), "main").is_err());
    }

    /// A rebase that stops in the repository's own folder leaves it detached
    /// with the rebase recorded in the common git directory, and git still
    /// reserves the branch there.
    #[test]
    fn worktree_holding_branch_finds_the_project_folder_rebasing_the_branch() {
        let repo = init_test_repo();
        run_git(repo.path(), &["checkout", "-b", "feature"]);
        commit_on_branch(repo.path(), "feature", "one");
        start_a_stopped_rebase(repo.path());
        let listed = list_worktrees(repo.path()).unwrap();
        assert!(
            listed[0].detached && listed[0].branch_name.is_none(),
            "a rebasing project folder lists no branch: {listed:?}"
        );
        assert!(
            git_refuses_another_checkout(repo.path(), "feature"),
            "git still reserves the branch mid-rebase"
        );
        let found = worktree_holding_branch(repo.path(), "feature")
            .unwrap()
            .expect("the rebasing project folder holds the branch");
        assert_eq!(
            found.worktree.path.canonicalize().unwrap(),
            repo.path().canonicalize().unwrap()
        );
        assert!(found.is_project_folder);
    }

    /// The project folder is the path the caller asked about, not whichever
    /// worktree git lists first: a project added from a LINKED worktree is
    /// that worktree, and the repository's own folder is just another place a
    /// branch can be checked out.
    #[test]
    fn worktree_holding_branch_names_a_linked_worktree_project_as_the_project_folder() {
        let (repo, _root, holder) = repo_with_feature_worktree();
        let in_main = worktree_holding_branch(&holder, "main")
            .unwrap()
            .expect("the repository's own folder has main checked out");
        assert_eq!(
            in_main.worktree.path.canonicalize().unwrap(),
            repo.path().canonicalize().unwrap()
        );
        assert!(
            !in_main.is_project_folder,
            "the project is the linked worktree, so the repository's folder is not it"
        );
        let in_project = worktree_holding_branch(&holder, "feature")
            .unwrap()
            .expect("the linked worktree has feature checked out");
        assert!(in_project.is_project_folder);
    }

    // ── branch_is_ancestor ───────────────────────────────────

    #[test]
    fn branch_is_ancestor_follows_history() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "base"]);
        commit_on_branch(repo.path(), "ahead", "one");
        assert!(branch_is_ancestor(repo.path(), "base", "ahead").unwrap());
        assert!(!branch_is_ancestor(repo.path(), "ahead", "base").unwrap());
        assert!(
            branch_is_ancestor(repo.path(), "base", "base").unwrap(),
            "a branch is its own ancestor"
        );
    }

    #[test]
    fn branch_is_ancestor_is_false_for_diverged_branches() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "base"]);
        commit_on_branch(repo.path(), "left", "left");
        run_git(repo.path(), &["reset", "--hard", "refs/heads/base"]);
        commit_on_branch(repo.path(), "right", "right");
        assert!(!branch_is_ancestor(repo.path(), "left", "right").unwrap());
        assert!(!branch_is_ancestor(repo.path(), "right", "left").unwrap());
    }

    #[test]
    fn branch_is_ancestor_fails_for_a_branch_that_does_not_exist() {
        let repo = init_test_repo();
        let result = branch_is_ancestor(repo.path(), "nope", "main");
        assert!(result.is_err(), "expected an error: {result:?}");
    }

    /// `--all` in either slot, read as a flag, would make merge-base refuse or
    /// answer about something else. Fully qualified, it is just a branch.
    #[test]
    fn branch_is_ancestor_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "base"]);
        commit_on_branch(repo.path(), "--all", "one");
        assert!(branch_is_ancestor(repo.path(), "base", "--all").unwrap());
        assert!(!branch_is_ancestor(repo.path(), "--all", "base").unwrap());
    }

    // ── moving a branch forward to a commit ──────────────────

    /// A repository with `behind` one commit behind `ahead`, plus `elsewhere`
    /// on a line of its own; returns the three tips and the commit that
    /// `behind` could be moved to.
    fn behind_ahead_and_elsewhere(repo: &Path) -> (String, String, String) {
        commit_on_branch(repo, "behind", "base");
        let base = rev_parse(repo, "refs/heads/behind");
        commit_on_branch(repo, "ahead", "pull request work");
        let ahead = rev_parse(repo, "refs/heads/ahead");
        run_git(repo, &["reset", "--hard", &base]);
        commit_on_branch(repo, "elsewhere", "other work");
        let elsewhere = rev_parse(repo, "refs/heads/elsewhere");
        (base, ahead, elsewhere)
    }

    #[test]
    fn a_branch_is_behind_a_commit_only_when_its_tip_is_strictly_older_on_the_same_line() {
        let repo = init_test_repo();
        let (base, ahead, elsewhere) = behind_ahead_and_elsewhere(repo.path());
        assert_eq!(
            branch_behind_commit(repo.path(), "behind", &ahead).unwrap(),
            Some(base.clone())
        );
        assert_eq!(
            branch_behind_commit(repo.path(), "ahead", &ahead).unwrap(),
            None,
            "a branch at the commit has nothing to move forward over"
        );
        assert_eq!(
            branch_behind_commit(repo.path(), "ahead", &base).unwrap(),
            None,
            "a branch with commits of its own is ahead, not behind"
        );
        assert_eq!(
            branch_behind_commit(repo.path(), "elsewhere", &ahead).unwrap(),
            None,
            "a diverged branch ({elsewhere}) is never moved"
        );
    }

    #[test]
    fn fast_forward_branch_moves_the_branch_and_refuses_when_it_changed_meanwhile() {
        let repo = init_test_repo();
        let (base, ahead, elsewhere) = behind_ahead_and_elsewhere(repo.path());

        // Someone moved the branch after the tip was read: the move is refused
        // and the branch stays where they put it.
        let refused = fast_forward_branch(repo.path(), "behind", &elsewhere, &ahead);
        assert!(refused.is_err(), "a stale tip must be refused: {refused:?}");
        assert_eq!(rev_parse(repo.path(), "refs/heads/behind"), base);

        fast_forward_branch(repo.path(), "behind", &base, &ahead).unwrap();
        assert_eq!(rev_parse(repo.path(), "refs/heads/behind"), ahead);
    }

    /// A dash-leading name is a ref, never an option, in both calls.
    #[test]
    fn moving_a_branch_forward_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "--all", "base");
        let base = rev_parse(repo.path(), "refs/heads/--all");
        commit_on_branch(repo.path(), "work", "pull request work");
        let ahead = rev_parse(repo.path(), "refs/heads/work");
        assert_eq!(
            branch_behind_commit(repo.path(), "--all", &ahead).unwrap(),
            Some(base.clone())
        );
        fast_forward_branch(repo.path(), "--all", &base, &ahead).unwrap();
        assert_eq!(rev_parse(repo.path(), "refs/heads/--all"), ahead);
    }

    #[test]
    fn a_worktree_holding_a_branch_fast_forwards_and_rewinds_with_its_files() {
        let repo = init_test_repo();
        let (base, ahead, elsewhere) = behind_ahead_and_elsewhere(repo.path());
        let root = tempfile::tempdir().unwrap();
        let wt = root.path().canonicalize().unwrap().join("wt");
        run_git(
            repo.path(),
            &["worktree", "add", wt.to_str().unwrap(), "behind"],
        );
        // A user's merge settings must not change what the move does.
        run_git(
            repo.path(),
            &["config", "branch.behind.mergeOptions", "--squash"],
        );
        assert_eq!(head_commit(&wt).unwrap(), base);
        assert!(!worktree_head_contains(&wt, &ahead).unwrap());
        fast_forward_worktree(&wt, &ahead).unwrap();
        assert_eq!(rev_parse(repo.path(), "refs/heads/behind"), ahead);
        assert!(worktree_head_contains(&wt, &ahead).unwrap());

        assert!(fast_forward_worktree(&wt, &elsewhere).is_err());
        assert_eq!(rev_parse(repo.path(), "refs/heads/behind"), ahead);

        assert!(rewind_worktree(&wt, &base, &base).is_err());
        rewind_worktree(&wt, &ahead, &base).unwrap();
        assert_eq!(rev_parse(repo.path(), "refs/heads/behind"), base);
    }

    /// A file in the worktree named like the commit id does not make the
    /// move ambiguous: the id is read as a revision.
    #[test]
    fn a_worktree_moves_to_a_commit_id_that_also_names_a_file_in_it() {
        let repo = init_test_repo();
        let (base, ahead, _) = behind_ahead_and_elsewhere(repo.path());
        let root = tempfile::tempdir().unwrap();
        let wt = root.path().canonicalize().unwrap().join("wt");
        run_git(
            repo.path(),
            &["worktree", "add", wt.to_str().unwrap(), "behind"],
        );
        fs::create_dir(wt.join(&ahead)).unwrap();
        fs::create_dir(wt.join(&base)).unwrap();
        fast_forward_worktree(&wt, &ahead).unwrap();
        assert_eq!(head_commit(&wt).unwrap(), ahead);
        rewind_worktree(&wt, &ahead, &base).unwrap();
        assert_eq!(head_commit(&wt).unwrap(), base);
    }

    // ── commit_is_in_branch_history ──────────────────────────

    fn rev_parse(repo: &Path, rev: &str) -> String {
        let out = test_support::git_command()
            .args(["rev-parse", "--verify", rev])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn commit_is_in_branch_history_accepts_only_commits_the_branch_contains() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "feature", "one");
        let older = rev_parse(repo.path(), "refs/heads/feature");
        commit_on_branch(repo.path(), "feature", "two");
        let tip = rev_parse(repo.path(), "refs/heads/feature");
        run_git(repo.path(), &["reset", "--hard", &older]);
        commit_on_branch(repo.path(), "other", "elsewhere");
        let elsewhere = rev_parse(repo.path(), "refs/heads/other");

        assert!(commit_is_in_branch_history(repo.path(), &tip, "feature"));
        assert!(commit_is_in_branch_history(repo.path(), &older, "feature"));
        assert!(
            !commit_is_in_branch_history(repo.path(), &elsewhere, "feature"),
            "a commit on a diverged line is not the branch's"
        );
        assert!(
            !commit_is_in_branch_history(
                repo.path(),
                "0123456789abcdef0123456789abcdef01234567",
                "feature"
            ),
            "a commit this clone does not have is never accepted"
        );
        assert!(
            !commit_is_in_branch_history(repo.path(), "HEAD", "feature"),
            "only an object id is a head commit"
        );
        assert!(!commit_is_in_branch_history(repo.path(), &tip, "missing"));

        assert!(branch_contains_commit(repo.path(), &tip, "feature").unwrap());
        assert!(branch_contains_commit(repo.path(), &older, "feature").unwrap());
        assert!(!branch_contains_commit(repo.path(), &elsewhere, "feature").unwrap());
        assert!(
            branch_contains_commit(repo.path(), &tip, "missing").is_err(),
            "a branch that does not exist is a failed check, not a no"
        );
    }

    #[test]
    fn commit_is_in_branch_history_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        commit_on_branch(repo.path(), "--all", "one");
        let tip = rev_parse(repo.path(), "refs/heads/--all");
        assert!(commit_is_in_branch_history(repo.path(), &tip, "--all"));
    }

    // ── refs_exist_below ─────────────────────────────────────

    #[test]
    fn refs_exist_below_finds_a_local_branch_under_the_name() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "pr-head-review/x"]);
        assert!(refs_exist_below(repo.path(), "pr-head-review").unwrap());
        assert!(!refs_exist_below(repo.path(), "pr-head-review-2").unwrap());
        assert!(
            !refs_exist_below(repo.path(), "pr-head").unwrap(),
            "a sibling name that merely shares a prefix is not below it"
        );
    }

    #[test]
    fn refs_exist_below_finds_a_remote_tracking_branch_under_the_name() {
        let repo = init_test_repo();
        run_git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/pr-head-review/x", "HEAD"],
        );
        assert!(refs_exist_below(repo.path(), "pr-head-review").unwrap());
    }

    #[test]
    fn refs_exist_below_ignores_a_branch_with_the_name_itself() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "--", "pr-head-review"]);
        assert!(
            !refs_exist_below(repo.path(), "pr-head-review").unwrap(),
            "the name itself is branch_exists's question, not this one's"
        );
    }

    /// A dash-leading name must be read as a ref pattern, never as a flag.
    #[test]
    fn refs_exist_below_reads_an_option_looking_name_as_a_pattern() {
        let repo = init_test_repo();
        run_git(repo.path(), &["update-ref", "refs/heads/--all/x", "HEAD"]);
        assert!(refs_exist_below(repo.path(), "--all").unwrap());
        assert!(!refs_exist_below(repo.path(), "--sort").unwrap());
    }

    #[test]
    fn refs_exist_below_fails_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert!(refs_exist_below(dir.path(), "main").is_err());
    }

    /// Every local branch of the repo, one per line, for the drift tests below.
    fn branch_list(repo_path: &Path) -> String {
        let listed = std::process::Command::new("git")
            .args([
                "-C",
                repo_path.to_string_lossy().as_ref(),
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&listed.stdout).to_string()
    }

    /// Create an agent, let its branch drift, delete it: the BIRTH branch must
    /// go too, or recreating the agent under its old name fails with "branch
    /// already exists".
    #[test]
    fn remove_worktree_also_deletes_a_drifted_initial_branch() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "born-here");
        // Drift exactly as a user does: switch the worktree onto a new branch.
        // `born-here` stays behind, and the poller rewrites `branch_name`.
        run_git(&wt, &["switch", "-c", "drifted"]);

        let result = remove_worktree(repo.path(), &wt, "drifted", Some("born-here")).unwrap();

        assert_eq!(result.branch, BranchDeletion::Deleted);
        assert_eq!(
            result.initial_branch,
            Some(BranchDeletion::Deleted),
            "the birth branch was deleted here, so the message can say so"
        );
        let branches = branch_list(repo.path());
        assert!(
            !branches.contains("drifted"),
            "the current branch must be gone: {branches}"
        );
        assert!(
            !branches.contains("born-here"),
            "the birth branch must be gone too: {branches}"
        );
    }

    /// An agent that never drifted has ONE branch, and the result must say so
    /// rather than claiming a second deletion the message would then narrate.
    #[test]
    fn remove_worktree_reports_no_initial_branch_when_it_matches_the_current_one() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "steady");

        let result = remove_worktree(repo.path(), &wt, "steady", Some("steady")).unwrap();

        assert_eq!(result.branch, BranchDeletion::Deleted);
        assert_eq!(result.initial_branch, None);
        assert!(result.initial_branch_note("steady").is_none());
    }

    /// A birth branch someone already deleted by hand is not a failure, and the
    /// message must not claim dux deleted it.
    #[test]
    fn remove_worktree_reports_an_initial_branch_that_was_already_gone() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "born-here");
        run_git(&wt, &["switch", "-c", "drifted"]);
        run_git(repo.path(), &["branch", "-D", "--", "born-here"]);

        let result = remove_worktree(repo.path(), &wt, "drifted", Some("born-here")).unwrap();

        assert_eq!(result.initial_branch, Some(BranchDeletion::AlreadyGone));
        assert_eq!(
            result.initial_branch_note("born-here").as_deref(),
            Some("Its original branch \"born-here\" was already gone.")
        );
    }

    /// `git branch -D` also fails when the branch is CHECKED OUT in another
    /// worktree. That is not "already gone": the branch is still there, so
    /// saying so would hide the name collision the message exists to warn
    /// about.
    #[test]
    fn remove_worktree_reports_a_branch_git_refused_to_delete() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "drifted");
        // A SECOND worktree holds `born-here`, which is exactly what makes git
        // refuse: the branch is checked out somewhere else.
        let holder = add_worktree(repo.path(), "born-here");
        assert!(holder.exists());

        let result = remove_worktree(repo.path(), &wt, "drifted", Some("born-here")).unwrap();

        let Some(BranchDeletion::Refused { reason }) = result.initial_branch.clone() else {
            panic!("expected a refusal, got {:?}", result.initial_branch);
        };
        assert!(
            reason.contains("born-here"),
            "git's own reason must be carried through: {reason}"
        );
        let branches = branch_list(repo.path());
        assert!(
            branches.contains("born-here"),
            "the refused branch really is still there: {branches}"
        );
        let note = result
            .initial_branch_note("born-here")
            .expect("a refusal is worth a sentence");
        assert!(
            note.contains("still there") && note.contains("git branch -D 'born-here'"),
            "the note must be honest and actionable: {note}"
        );
        assert!(
            result.refused_a_branch(),
            "a refusal on the BIRTH branch alone still leaves something on disk"
        );
    }

    /// The one predicate every surface asks before choosing a warning over an
    /// info, pinned on each branch slot so a rewrite cannot quietly drop one.
    #[test]
    fn refused_a_branch_answers_for_either_branch_slot() {
        let refused = BranchDeletion::Refused {
            reason: "error: cannot delete branch".to_string(),
        };
        assert!(!RemoveResult::default().refused_a_branch());
        assert!(
            !RemoveResult {
                branch: BranchDeletion::AlreadyGone,
                initial_branch: Some(BranchDeletion::Deleted),
            }
            .refused_a_branch(),
            "nothing was left behind, so nothing is refused"
        );
        assert!(
            RemoveResult {
                branch: refused.clone(),
                initial_branch: None,
            }
            .refused_a_branch()
        );
        assert!(
            RemoveResult {
                branch: BranchDeletion::Deleted,
                initial_branch: Some(refused),
            }
            .refused_a_branch()
        );
    }

    /// The same refusal on the branch the worktree itself was on, which is the
    /// half the delete message narrates first.
    #[test]
    fn remove_worktree_reports_a_refused_current_branch() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "shared");
        // Point the removed worktree's record at a branch a DIFFERENT worktree
        // is holding, the shape a stale session record produces.
        let holder = add_worktree(repo.path(), "held-elsewhere");
        assert!(holder.exists());

        let result = remove_worktree(repo.path(), &wt, "held-elsewhere", None).unwrap();

        assert!(
            matches!(result.branch, BranchDeletion::Refused { .. }),
            "expected a refusal, got {:?}",
            result.branch
        );
        assert!(
            branch_list(repo.path()).contains("held-elsewhere"),
            "the branch survives the refusal"
        );
    }

    /// A branch nobody ever created is still "already gone", not a refusal: the
    /// disambiguation is a plumbing question about the ref, not a reading of
    /// git's prose.
    #[test]
    fn remove_worktree_reports_a_never_existing_branch_as_already_gone() {
        let repo = init_test_repo();

        let result = remove_worktree(
            repo.path(),
            &repo.path().join("gone"),
            "no-such-branch",
            None,
        )
        .unwrap();

        assert_eq!(result.branch, BranchDeletion::AlreadyGone);
    }

    #[test]
    fn a_refusal_note_names_the_branch_the_reason_and_the_way_out() {
        let note = branch_refusal_note(
            "feat",
            "error: cannot delete branch 'feat' used by worktree at '/tmp/w'",
        );
        assert_eq!(
            note,
            "Git refused to delete branch \"feat\": cannot delete branch 'feat' used by \
             worktree at '/tmp/w'. Delete it yourself with git branch -D 'feat', or give \
             the next agent a different name."
        );
    }

    /// Run the suggested command the way a user pasting it would, through a
    /// POSIX shell, with `git` shadowed by a function that records its argv one
    /// NUL-terminated argument at a time. Returns the arguments `git` received
    /// after `branch -D`, and whether anything else ran (a file the crafted
    /// names would `touch`).
    fn run_suggested_delete(branch: &str) -> (Vec<String>, bool) {
        let dir = tempfile::tempdir().expect("scratch dir");
        let command = branch_delete_command(branch);
        let script = format!("git() {{ shift 2; printf '%s\\0' \"$@\" > argv; }}; {command}");
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&script)
            .current_dir(dir.path())
            .status()
            .expect("run sh");
        assert!(status.success(), "the command must parse: {command}");
        let raw = std::fs::read(dir.path().join("argv")).expect("git was called");
        let args = raw
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8(s.to_vec()).unwrap())
            .collect();
        let injected = dir.path().join("INJECTED").exists();
        (args, injected)
    }

    /// A branch name is attacker-shaped text (a pull request's head branch
    /// reaches dux verbatim), and the delete command is one a user copies into
    /// a shell. Double quotes left `$`, backticks and a closing quote live, so a
    /// crafted name ran its own command.
    #[test]
    fn the_suggested_delete_command_passes_a_crafted_name_as_one_argument() {
        let crafted = "foo\";touch${IFS}INJECTED;echo\"";
        let (args, injected) = run_suggested_delete(crafted);
        assert_eq!(args, vec![crafted.to_string()]);
        assert!(!injected, "the crafted name ran a command of its own");
    }

    #[test]
    fn the_suggested_delete_command_survives_a_single_quote_in_the_name() {
        let name = "it's';touch INJECTED;'";
        let (args, injected) = run_suggested_delete(name);
        assert_eq!(args, vec![name.to_string()]);
        assert!(!injected, "the name broke out of its quotes");
    }

    #[test]
    fn a_git_reason_is_tidied_without_being_rewritten() {
        assert_eq!(clean_git_reason("error: boom"), "boom.");
        assert_eq!(clean_git_reason("fatal: boom."), "boom.");
        assert_eq!(clean_git_reason("  "), "git gave no reason.");
    }

    /// A dash-leading refname on the SECOND deletion path: without `--` git
    /// reads the birth branch's name as a flag and leaves the ref behind while
    /// still exiting 0, so dux would report a clean delete of something it never
    /// touched.
    #[test]
    fn remove_worktree_deletes_an_initial_branch_whose_name_looks_like_an_option() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "drifted");
        // `git branch` refuses to create a dash-leading name; plumbing does not,
        // and such a ref really can reach dux.
        run_git(repo.path(), &["update-ref", "refs/heads/--delete", "HEAD"]);

        let result = remove_worktree(repo.path(), &wt, "drifted", Some("--delete")).unwrap();

        assert_eq!(
            result.initial_branch,
            Some(BranchDeletion::Deleted),
            "the ref should have been deleted, not read as the --delete flag"
        );
        let branches = branch_list(repo.path());
        assert!(
            !branches.contains("--delete"),
            "the ref should be gone: {branches}"
        );
    }

    /// An empty birth branch (a session record that never recorded one) is not
    /// a branch to delete, and must not turn into a `git branch -D ""`.
    #[test]
    fn remove_worktree_ignores_an_empty_initial_branch() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "steady");

        let result = remove_worktree(repo.path(), &wt, "steady", Some("")).unwrap();

        assert_eq!(result.initial_branch, None);
    }

    /// The defect this pins is the worst shape in the family: git obeys the
    /// start point as a FLAG, builds the worktree off HEAD, and exits 0, so dux
    /// reports a successful agent creation on a worktree branched from the
    /// wrong commit. Unlike `create_worktree_existing_branch`, the call shape
    /// offers no accidental protection, because the worktree path here comes
    /// from `branch_name` and never from `start_point`.
    ///
    /// Note which names are covered. A `--` separator alone is NOT enough at
    /// this call shape, which was MEASURED: `git worktree add` consumes the
    /// separator itself and then forwards the start point to an internal
    /// `git branch <name> <start-point>` with no separator of its own, so
    /// `--force` and `--quiet` (names `git branch` accepts) still branch from
    /// HEAD and still exit 0 even with `--` or `--end-of-options` in place.
    /// Resolving the start point to an object id first is what actually closes
    /// it, and that is what the function now does.
    #[test]
    fn create_worktree_from_start_point_reads_an_option_looking_start_point_as_a_ref() {
        for name in ["--force", "--quiet", "--no-checkout", "--lock"] {
            let repo = init_test_repo();
            // `git branch` refuses a dash-leading name but plumbing does not,
            // and a ref like this is what dux would then be handed as a
            // project's leading branch.
            run_git(
                repo.path(),
                &["update-ref", &format!("refs/heads/{name}"), "HEAD"],
            );
            // Move HEAD on past it so branching from HEAD is distinguishable
            // from branching from the requested start point.
            fs::write(repo.path().join("moved.txt"), "after\n").unwrap();
            commit_all(repo.path(), "move main ahead");

            let start_oid = run_git_capture(
                repo.path(),
                &["rev-parse", &format!("refs/heads/{name}")],
                "resolve start point",
            )
            .unwrap();
            let head_oid = head_commit(repo.path()).unwrap();
            assert_ne!(start_oid, head_oid, "test setup must separate the two");

            let worktrees_root = repo.path().join("wt-root");
            let result = create_worktree_from_start_point(
                repo.path(),
                &worktrees_root,
                "proj",
                Some(name),
                Some("agent-branch"),
            );

            match result {
                Ok((_, path)) => {
                    // Succeeding is only acceptable if it really did use the
                    // requested start point. Branching from HEAD and reporting
                    // success is the defect.
                    let built = head_commit(&path).unwrap();
                    assert_eq!(
                        built, start_oid,
                        "start point '{name}' was obeyed as a flag: the worktree \
                         was branched from HEAD and dux reported success",
                    );
                }
                Err(_) => {
                    // Refusing outright is also correct: nothing was built.
                    assert!(
                        !worktrees_root.join("proj").join("agent-branch").exists(),
                        "a refused start point '{name}' must leave no worktree",
                    );
                }
            }
        }
    }

    /// The ordinary path must keep working: a plain branch name as a start
    /// point still produces a worktree at that branch's commit.
    #[test]
    fn create_worktree_from_start_point_still_honours_an_ordinary_branch_name() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "start-here"]);
        fs::write(repo.path().join("moved.txt"), "after\n").unwrap();
        commit_all(repo.path(), "move main ahead");
        let want = run_git_capture(
            repo.path(),
            &["rev-parse", "refs/heads/start-here"],
            "resolve start point",
        )
        .unwrap();

        let worktrees_root = repo.path().join("wt-root");
        let (_, path) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            Some("start-here"),
            Some("agent-branch"),
        )
        .unwrap();
        assert_eq!(head_commit(&path).unwrap(), want);
    }

    /// A start point naming nothing must fail loudly rather than quietly
    /// producing a worktree off HEAD.
    #[test]
    fn create_worktree_from_start_point_refuses_a_start_point_that_names_nothing() {
        let repo = init_test_repo();
        let worktrees_root = repo.path().join("wt-root");
        let result = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            Some("no-such-branch"),
            Some("agent-branch"),
        );
        assert!(result.is_err(), "expected a refusal, got: {result:?}");
        assert!(
            !worktrees_root.join("proj").join("agent-branch").exists(),
            "no worktree should have been created"
        );
    }

    /// `git branch -m <old> <new>` reads a dash-leading old name as an option.
    /// MEASURED without the separator: `git branch -m --force renamed` renames
    /// the CURRENT branch (forcibly) and leaves the requested one untouched, so
    /// dux renames the wrong branch and reports success.
    #[test]
    fn rename_branch_reads_an_option_looking_old_name_as_a_ref() {
        let repo = init_test_repo();
        run_git(repo.path(), &["update-ref", "refs/heads/--force", "HEAD"]);
        let before = current_branch(repo.path()).unwrap();

        let _ = rename_branch(repo.path(), "--force", "renamed");

        assert_eq!(
            current_branch(repo.path()).unwrap(),
            before,
            "the CURRENT branch must not have been renamed",
        );
        let refs = run_git_capture(
            repo.path(),
            &["for-each-ref", "--format=%(refname)", "refs/heads"],
            "list refs",
        )
        .unwrap();
        assert!(
            !refs.contains("refs/heads/--force"),
            "the requested branch should have been renamed away, got: {refs}",
        );
    }

    /// `git pull` is the one shape in this family where a `--` separator buys
    /// NOTHING. MEASURED on git 2.55 with `GIT_TRACE=1`:
    ///
    /// ```text
    /// $ git pull --ff-only origin -- --force
    /// trace: run_command: git fetch --update-head-ok origin --force
    /// ```
    ///
    /// The separator is consumed by `pull` and the refspec is forwarded to an
    /// internal `fetch` carrying none of its own, exactly the mechanism this
    /// file already documents for `git worktree add`. So a branch named
    /// `--force` is fetched as a FLAG: nothing is fetched, nothing is merged,
    /// git exits 0 and dux reports a successful refresh of a branch it never
    /// touched. `--depth=1` is worse: it writes `.git/shallow` into the user's
    /// source checkout and converts it to a shallow clone.
    ///
    /// Both names reach here from real state (`pull_branch` takes the project's
    /// branch, `pull_current_branch` takes `current_branch_opt`), so this pins
    /// the fully-qualified refspec that actually closes it.
    #[test]
    fn pull_reads_an_option_looking_branch_as_a_ref() {
        for name in ["--force", "--depth=1"] {
            let repo = init_test_repo();
            let first = head_commit(repo.path()).unwrap();
            // `git branch` refuses a dash-leading name but plumbing does not,
            // and a ref like this is what dux is then handed to pull.
            run_git(
                repo.path(),
                &["update-ref", &format!("refs/heads/{name}"), &first],
            );
            // A second empty commit: same tree, so switching HEAD onto the
            // older commit below still leaves a clean worktree.
            run_git(repo.path(), &["commit", "--allow-empty", "-m", "ahead"]);
            let ahead = head_commit(repo.path()).unwrap();
            assert_ne!(first, ahead, "test setup must separate the two commits");

            bare_origin(repo.path());
            run_git(
                repo.path(),
                &[
                    "push",
                    "origin",
                    &format!("refs/heads/main:refs/heads/{name}"),
                ],
            );
            // Park HEAD on the option-looking branch, one commit behind origin.
            run_git(
                repo.path(),
                &["symbolic-ref", "HEAD", &format!("refs/heads/{name}")],
            );
            run_git(repo.path(), &["reset", "--mixed", "--quiet"]);
            assert_eq!(head_commit(repo.path()).unwrap(), first);

            let result = pull_origin_branch(
                repo.path(),
                name,
                &crate::checkout_move::CheckoutMoveGuard::default(),
                TEST_NETWORK_TIMEOUT,
                StartedBy::User,
            );

            assert!(
                !repo.path().join(".git").join("shallow").exists(),
                "pulling branch '{name}' must not have shallowed the user's checkout",
            );
            assert_eq!(
                head_commit(repo.path()).unwrap(),
                ahead,
                "branch '{name}' was obeyed as a flag: it was never fetched \
                 and never merged ({result:?})",
            );
        }
    }

    #[test]
    fn pull_still_fast_forwards_an_ordinary_branch_name() {
        let repo = init_test_repo();
        let first = head_commit(repo.path()).unwrap();
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "ahead"]);
        let ahead = head_commit(repo.path()).unwrap();

        bare_origin(repo.path());
        run_git(
            repo.path(),
            &["push", "origin", "refs/heads/main:refs/heads/main"],
        );
        run_git(repo.path(), &["reset", "--hard", "--quiet", &first]);

        pull_origin_branch(
            repo.path(),
            "main",
            &crate::checkout_move::CheckoutMoveGuard::default(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
        )
        .unwrap();
        assert_eq!(head_commit(repo.path()).unwrap(), ahead);
    }

    /// A repository whose `main` and origin's `main` have each moved on from the commit
    /// they share, one commit here and two there. Answers the bare origin, which the
    /// caller keeps alive, then the local and origin tips.
    fn diverged_from_origin(repo: &Path) -> (tempfile::TempDir, String, String) {
        let remote = tempfile::tempdir().unwrap();
        run_git(remote.path(), &["init", "--bare", "-b", "main"]);
        run_git(
            repo,
            &["remote", "add", "origin", remote.path().to_str().unwrap()],
        );
        run_git(repo, &["push", "origin", "refs/heads/main:refs/heads/main"]);
        let shared = head_commit(repo).unwrap();
        run_git(repo, &["commit", "--allow-empty", "-m", "origin one"]);
        run_git(repo, &["commit", "--allow-empty", "-m", "origin two"]);
        run_git(repo, &["push", "origin", "refs/heads/main:refs/heads/main"]);
        let origin_tip = head_commit(repo).unwrap();
        run_git(repo, &["reset", "--hard", "--quiet", &shared]);
        run_git(repo, &["commit", "--allow-empty", "-m", "local one"]);
        let local_tip = head_commit(repo).unwrap();
        (remote, local_tip, origin_tip)
    }

    /// The answer comes from what dux last fetched: origin itself is gone, and the
    /// divergence is still told; a branch origin never had has none.
    #[test]
    fn recorded_divergence_reads_the_last_fetch_without_asking_origin() {
        let repo = init_test_repo();
        let (remote, local_tip, origin_tip) = diverged_from_origin(repo.path());
        drop(remote);

        assert_eq!(
            recorded_divergence(repo.path(), "main").unwrap(),
            Some(Divergence {
                origin_tip,
                local_only: 1,
                origin_only: 2,
            })
        );
        run_git(repo.path(), &["branch", "only-here", &local_tip]);
        assert_eq!(recorded_divergence(repo.path(), "only-here").unwrap(), None);
    }

    fn pull_for_new_agent_in(repo: &Path) -> std::result::Result<PulledBase, PullFailure> {
        pull_for_new_agent(
            repo,
            "main",
            &crate::checkout_move::CheckoutMoveGuard::default(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
        )
    }

    #[test]
    fn commits_not_in_counts_what_only_one_side_has() {
        let repo = init_test_repo();
        let (_remote, local_tip, origin_tip) = diverged_from_origin(repo.path());
        assert_eq!(
            commits_not_in(repo.path(), &local_tip, &origin_tip).unwrap(),
            1
        );
        assert_eq!(
            commits_not_in(repo.path(), &origin_tip, &local_tip).unwrap(),
            2
        );
        assert_eq!(
            commits_not_in(repo.path(), &local_tip, &local_tip).unwrap(),
            0
        );
    }

    #[test]
    fn divergence_from_answers_only_for_a_branch_neither_side_contains() {
        let repo = init_test_repo();
        let shared = head_commit(repo.path()).unwrap();
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "ahead"]);
        let ahead = head_commit(repo.path()).unwrap();
        // One side holds the other: a fast-forward or no move settles it.
        assert_eq!(divergence_from(repo.path(), "main", &shared).unwrap(), None);
        run_git(repo.path(), &["reset", "--hard", "--quiet", &shared]);
        assert_eq!(divergence_from(repo.path(), "main", &ahead).unwrap(), None);

        let repo = init_test_repo();
        let (_remote, _local_tip, origin_tip) = diverged_from_origin(repo.path());
        assert_eq!(
            divergence_from(repo.path(), "main", &origin_tip).unwrap(),
            Some(Divergence {
                origin_tip,
                local_only: 1,
                origin_only: 2,
            })
        );
    }

    #[test]
    fn a_new_agent_pull_leaves_a_diverged_checkout_where_it_is() {
        let repo = init_test_repo();
        let (_remote, local_tip, origin_tip) = diverged_from_origin(repo.path());
        std::fs::write(repo.path().join("mine.txt"), "uncommitted\n").unwrap();

        let pulled = pull_for_new_agent_in(repo.path()).unwrap();

        assert_eq!(
            pulled,
            PulledBase::Diverged(Divergence {
                origin_tip,
                local_only: 1,
                origin_only: 2,
            })
        );
        assert_eq!(head_commit(repo.path()).unwrap(), local_tip);
        assert!(repo.path().join("mine.txt").exists());
    }

    #[test]
    fn a_new_agent_pull_fast_forwards_a_branch_only_origin_moved() {
        let repo = init_test_repo();
        let behind = head_commit(repo.path()).unwrap();
        bare_origin(repo.path());
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "ahead"]);
        let ahead = head_commit(repo.path()).unwrap();
        run_git(
            repo.path(),
            &["push", "origin", "refs/heads/main:refs/heads/main"],
        );
        run_git(repo.path(), &["reset", "--hard", "--quiet", &behind]);

        assert_eq!(
            pull_for_new_agent_in(repo.path()).unwrap(),
            PulledBase::Local
        );
        assert_eq!(head_commit(repo.path()).unwrap(), ahead);
    }

    #[test]
    fn a_new_agent_pull_keeps_a_branch_that_is_ahead_of_origin() {
        let repo = init_test_repo();
        bare_origin(repo.path());
        run_git(
            repo.path(),
            &["push", "origin", "refs/heads/main:refs/heads/main"],
        );
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "ahead"]);
        let ahead = head_commit(repo.path()).unwrap();

        assert_eq!(
            pull_for_new_agent_in(repo.path()).unwrap(),
            PulledBase::Local
        );
        assert_eq!(head_commit(repo.path()).unwrap(), ahead);
    }

    #[test]
    fn a_new_agent_pull_names_an_unreachable_origin_as_a_failed_fetch() {
        let repo = init_test_repo();
        run_git(
            repo.path(),
            &["remote", "add", "origin", "/nonexistent/dux-test-origin"],
        );
        assert!(matches!(
            pull_for_new_agent_in(repo.path()),
            Err(PullFailure::Fetch(_))
        ));
    }

    /// Origin tracks a file called `vendor` where this checkout holds an ignored
    /// folder `vendor/lib`: the update would delete the folder. Returns that folder.
    fn origin_tracks_a_file_over_an_ignored_folder(repo: &Path) -> PathBuf {
        std::fs::write(repo.join(".gitignore"), "vendor/\n").unwrap();
        run_git(repo, &["add", ".gitignore"]);
        run_git(repo, &["commit", "-m", "ignore vendor"]);
        let behind = head_commit(repo).unwrap();
        bare_origin(repo);
        std::fs::write(repo.join("vendor"), "a file now\n").unwrap();
        run_git(repo, &["add", "-f", "vendor"]);
        run_git(repo, &["commit", "-m", "vendor is a file"]);
        run_git(repo, &["push", "origin", "refs/heads/main:refs/heads/main"]);
        run_git(repo, &["reset", "--hard", "--quiet", &behind]);
        let inside = repo.join("vendor").join("lib");
        std::fs::create_dir_all(&inside).unwrap();
        inside
    }

    fn refused_blocker(
        repo: &Path,
        guard: &crate::checkout_move::CheckoutMoveGuard,
    ) -> crate::destructive::Blocker {
        let result = pull_for_new_agent(repo, "main", guard, TEST_NETWORK_TIMEOUT, StartedBy::User);
        match result {
            Err(PullFailure::Refused(blocker, _)) => blocker,
            other => panic!("expected a refused pull, got {other:?}"),
        }
    }

    #[test]
    fn a_refused_pull_says_what_kind_of_thing_was_in_the_way() {
        use crate::destructive::Blocker;
        let repo = init_test_repo();
        let inside = origin_tracks_a_file_over_an_ignored_folder(repo.path());
        let db = tempfile::tempdir().unwrap();
        let guard_with = |ops: crate::worktree_ops::WorktreeOps,
                          projects: Vec<(String, String)>,
                          ptys: Vec<crate::checkout_move::Pty>| {
            crate::checkout_move::CheckoutMoveGuard::new(
                crate::process_sessions::AgentProcessRegistry::default(),
                db.path().join("sessions.sqlite3"),
                ops,
                Vec::new(),
                projects,
                ptys,
            )
        };

        let terminal = guard_with(
            crate::worktree_ops::WorktreeOps::default(),
            Vec::new(),
            vec![(inside.clone(), None, "a terminal runs there", false)],
        );
        assert_eq!(refused_blocker(repo.path(), &terminal), Blocker::Occupied);

        let other_project = guard_with(
            crate::worktree_ops::WorktreeOps::default(),
            vec![("other".into(), inside.to_string_lossy().into_owned())],
            Vec::new(),
        );
        assert_eq!(
            refused_blocker(repo.path(), &other_project),
            Blocker::Nested
        );

        let ops = crate::worktree_ops::WorktreeOps::default();
        let _push = ops
            .hold(&inside, crate::worktree_ops::WorktreeOpKind::Push)
            .unwrap();
        let held = guard_with(ops, Vec::new(), Vec::new());
        assert_eq!(refused_blocker(repo.path(), &held), Blocker::Claimed);

        let standalone_at = |folder: &Path| {
            let now = chrono::Utc::now();
            crate::model::AgentSession {
                id: "sa1".to_string(),
                slot_tab_id: "sa1-slot".to_string(),
                provider: crate::model::ProviderKind::new("claude"),
                workspace: crate::model::AgentWorkspace::Folder(
                    crate::model::FolderWorkspace::chosen(folder.to_string_lossy().into_owned()),
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: crate::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            }
        };
        let stored = crate::checkout_move::CheckoutMoveGuard::new(
            crate::process_sessions::AgentProcessRegistry::default(),
            db.path().join("sessions.sqlite3"),
            crate::worktree_ops::WorktreeOps::default(),
            vec![standalone_at(&inside)],
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(refused_blocker(repo.path(), &stored), Blocker::Standalone);

        let mut persons = standalone_at(&inside);
        persons.workspace =
            crate::model::AgentWorkspace::External(crate::model::ExternalWorkspace {
                project_id: "p1".to_string(),
                project_path: Some(repo.path().to_string_lossy().into_owned()),
                source_branch: "main".to_string(),
                branch_name: "mine".to_string(),
                initial_branch: "mine".to_string(),
                worktree_path: inside.to_string_lossy().into_owned(),
            });
        let theirs = crate::checkout_move::CheckoutMoveGuard::new(
            crate::process_sessions::AgentProcessRegistry::default(),
            db.path().join("sessions.sqlite3"),
            crate::worktree_ops::WorktreeOps::default(),
            vec![persons],
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(
            refused_blocker(repo.path(), &theirs),
            Blocker::PersonsWorktree
        );
    }

    /// An error from the guard that is not one of its refusals is a failure of the pull,
    /// whatever its text says: here the commit to check out does not exist, and its name
    /// reads like a refusal.
    #[test]
    fn a_guard_error_that_is_not_a_refusal_is_a_failed_pull() {
        let repo = tempfile::tempdir().unwrap();
        run_git(repo.path(), &["init", "-q", "-b", "main"]);
        let lookalike = "dux did not pull: Nothing in the checkout changed";
        let stop = fast_forward_checkout(
            repo.path(),
            lookalike,
            &crate::checkout_move::CheckoutMoveGuard::default(),
        )
        .expect_err("the commit does not exist");
        let FastForwardStop::Failed(error) = stop else {
            panic!("a guard error that is not a refusal must be a failure");
        };
        assert!(
            error
                .downcast_ref::<crate::checkout_move::Refusal>()
                .is_none(),
            "{error:#}"
        );
    }

    #[test]
    fn a_new_agent_pull_names_a_blocked_fast_forward_as_a_failed_move() {
        let repo = init_test_repo();
        std::fs::write(repo.path().join("shared.txt"), "base\n").unwrap();
        run_git(repo.path(), &["add", "shared.txt"]);
        run_git(repo.path(), &["commit", "-m", "base"]);
        let behind = head_commit(repo.path()).unwrap();
        bare_origin(repo.path());
        std::fs::write(repo.path().join("shared.txt"), "origin's\n").unwrap();
        run_git(repo.path(), &["commit", "-am", "origin edits shared"]);
        run_git(
            repo.path(),
            &["push", "origin", "refs/heads/main:refs/heads/main"],
        );
        run_git(repo.path(), &["reset", "--hard", "--quiet", &behind]);
        std::fs::write(repo.path().join("shared.txt"), "mine, uncommitted\n").unwrap();

        let result = pull_for_new_agent_in(repo.path());

        assert!(
            matches!(result, Err(PullFailure::FastForward(_))),
            "{result:?}"
        );
        assert_eq!(head_commit(repo.path()).unwrap(), behind);
    }

    /// An origin that fetches only some branches never updates `refs/remotes/origin/main`
    /// on its own; the pull records what it fetched there so the commits are known as
    /// origin's, whatever the remote's fetch refspec says.
    #[test]
    fn a_new_agent_pull_records_origins_commit_when_the_remote_fetches_other_branches() {
        let repo = init_test_repo();
        let (_remote, _local_tip, origin_tip) = diverged_from_origin(repo.path());
        run_git(
            repo.path(),
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/other:refs/remotes/origin/other",
            ],
        );
        run_git(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );

        pull_for_new_agent_in(repo.path()).unwrap();

        assert_eq!(
            run_git_capture(
                repo.path(),
                &["rev-parse", "refs/remotes/origin/main"],
                "read origin's branch"
            )
            .unwrap(),
            origin_tip
        );
    }

    #[test]
    fn push_reads_an_option_looking_branch_as_a_ref_and_pushes_nothing_else() {
        let repo = init_test_repo();
        let remote = bare_origin(repo.path());
        run_git(repo.path(), &["branch", "unrelated"]);
        // A branch named `--all` reaches `push` through current_branch_opt, and
        // without `--` git reads it as the flag that pushes EVERY branch.
        run_git(repo.path(), &["update-ref", "refs/heads/--all", "HEAD"]);
        run_git(repo.path(), &["symbolic-ref", "HEAD", "refs/heads/--all"]);

        let _ = push(repo.path(), TEST_NETWORK_TIMEOUT, StartedBy::User);

        let heads = std::process::Command::new("git")
            .args([
                "-C",
                remote.to_string_lossy().as_ref(),
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
            ])
            .output()
            .unwrap();
        let heads = String::from_utf8_lossy(&heads.stdout);
        assert!(
            !heads.contains("unrelated"),
            "push must not have fanned out to every branch: {heads}"
        );
    }

    /// A leading `+` is a refspec's force marker, and git allows it in a
    /// branch name, so pushing a branch called `+feature` must push that
    /// branch rather than force-push `feature` over the remote's.
    #[test]
    fn push_reads_a_plus_leading_branch_as_a_ref_and_forces_nothing() {
        let repo = init_test_repo();
        let remote = bare_origin(repo.path());
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "theirs"]);
        run_git(
            repo.path(),
            &["push", "-q", "origin", "HEAD:refs/heads/feature"],
        );
        let theirs = head_commit(repo.path()).unwrap();
        run_git(repo.path(), &["reset", "--hard", "--quiet", "HEAD~1"]);
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "mine"]);
        run_git(repo.path(), &["branch", "feature"]);
        run_git(repo.path(), &["branch", "+feature"]);
        run_git(
            repo.path(),
            &["symbolic-ref", "HEAD", "refs/heads/+feature"],
        );
        let mine = head_commit(repo.path()).unwrap();

        push(repo.path(), TEST_NETWORK_TIMEOUT, StartedBy::User).unwrap();

        let remote_tip = |name: &str| {
            let out = test_support::git_command()
                .args([
                    "-C",
                    remote.to_string_lossy().as_ref(),
                    "rev-parse",
                    "--verify",
                ])
                .arg(format!("refs/heads/{name}"))
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(
            remote_tip("feature"),
            theirs,
            "feature was force-pushed over"
        );
        assert_eq!(remote_tip("+feature"), mine);
        let upstream = test_support::git_command()
            .args(["-C", repo.path().to_string_lossy().as_ref()])
            .args(["config", "branch.+feature.merge"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&upstream.stdout).trim(),
            "refs/heads/+feature",
            "the push still sets the upstream"
        );
    }

    /// The commit `name` points at in `repo`, or an empty string when there is none.
    fn tip_in(repo: &Path, name: &str) -> String {
        let out = test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "rev-parse",
                "--verify",
                "--quiet",
            ])
            .arg(name)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The configuration the person gave `main` in `repo`: its upstream, the
    /// remote its pushes go to, and the ref on origin they update.
    fn remote_config(repo: &Path) -> String {
        let out = test_support::git_command()
            .args(["-C", repo.to_string_lossy().as_ref(), "config", "--list"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|line| {
                line.starts_with("branch.main.")
                    || line.starts_with("remote.pushdefault")
                    || line.starts_with("remote.origin.push=")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Ways the person's configuration can send `main` somewhere other than
    /// origin's `main`, as `git config` arguments, with words the refusal says.
    const ELSEWHERE: [(&str, &[&[&str]], &str); 6] = [
        (
            "tracks origin's other branch",
            &[
                &["branch.main.remote", "origin"],
                &["branch.main.merge", "refs/heads/other"],
            ],
            "origin/other",
        ),
        (
            "tracks another remote's branch of the same name",
            &[
                &["branch.main.remote", "upstream"],
                &["branch.main.merge", "refs/heads/main"],
            ],
            "upstream/main",
        ),
        (
            "tracks a local branch",
            &[
                &["branch.main.remote", "."],
                &["branch.main.merge", "refs/heads/other"],
            ],
            "other",
        ),
        (
            "pushes to another remote by branch.main.pushRemote",
            &[
                &["branch.main.remote", "origin"],
                &["branch.main.merge", "refs/heads/main"],
                &["branch.main.pushRemote", "upstream"],
            ],
            "upstream",
        ),
        (
            "pushes to another remote by remote.pushDefault",
            &[&["remote.pushDefault", "upstream"]],
            "upstream",
        ),
        (
            "pushes to another name on origin by remote.origin.push",
            &[&["remote.origin.push", "refs/heads/main:refs/heads/elsewhere"]],
            "refs/heads/elsewhere",
        ),
    ];

    /// A repository on `main` with origin and a second remote `upstream`, both
    /// holding `main` and `other`, and one commit of the person's own on top.
    fn repo_with_two_remotes() -> (tempfile::TempDir, PathBuf) {
        let repo = init_test_repo();
        let remote = bare_origin(repo.path());
        run_git(repo.path(), &["push", "-q", "origin", "main", "main:other"]);
        run_git(
            repo.path(),
            &[
                "remote",
                "add",
                "upstream",
                remote.to_string_lossy().as_ref(),
            ],
        );
        run_git(repo.path(), &["fetch", "-q", "upstream"]);
        run_git(repo.path(), &["fetch", "-q", "origin"]);
        run_git(repo.path(), &["branch", "other"]);
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "mine"]);
        (repo, remote)
    }

    /// The person's configuration may send their branch somewhere other than
    /// origin's branch of the same name; a push from dux would go to origin's
    /// all the same, so it is refused, says where the configuration sends it,
    /// pushes nothing and leaves the configuration as it was.
    #[test]
    fn a_persons_push_refuses_a_branch_their_configuration_sends_elsewhere() {
        for (case, settings, said) in ELSEWHERE {
            let (repo, remote) = repo_with_two_remotes();
            for setting in settings {
                run_git(repo.path(), &[&["config"], *setting].concat());
            }
            let before = remote_config(repo.path());
            let origin_tip = tip_in(&remote, "refs/heads/main");

            let result = push_with(
                repo.path(),
                TEST_NETWORK_TIMEOUT,
                StartedBy::User,
                RemoteRule::Persons,
            );

            let error = result.expect_err(case);
            let said_text = failure_reason(&error).message().to_string();
            assert!(said_text.contains(said), "{case}: {said_text}");
            assert!(said_text.contains("origin/main"), "{case}: {said_text}");
            assert!(
                said_text.contains("nothing was pushed"),
                "{case}: {said_text}"
            );
            assert_eq!(
                tip_in(&remote, "refs/heads/main"),
                origin_tip,
                "{case}: pushed"
            );
            assert_eq!(tip_in(&remote, "refs/heads/elsewhere"), "", "{case}");
            assert_eq!(remote_config(repo.path()), before, "{case}: configuration");
        }
    }

    /// A branch that tracks nothing, or tracks origin's branch of its own
    /// name, is pushed to origin's branch of its name, and the push writes no
    /// upstream into the configuration.
    #[test]
    fn a_persons_push_publishes_their_branch_and_writes_no_configuration() {
        let repo = init_test_repo();
        let remote = bare_origin(repo.path());
        assert_eq!(remote_config(repo.path()), "");

        push_with(
            repo.path(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
            RemoteRule::Persons,
        )
        .unwrap();
        assert_eq!(
            tip_in(&remote, "refs/heads/main"),
            head_commit(repo.path()).unwrap()
        );
        assert_eq!(remote_config(repo.path()), "", "the push set an upstream");

        run_git(repo.path(), &["branch", "--set-upstream-to=origin/main"]);
        let tracking = remote_config(repo.path());
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "more"]);
        push_with(
            repo.path(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
            RemoteRule::Persons,
        )
        .unwrap();
        assert_eq!(
            tip_in(&remote, "refs/heads/main"),
            head_commit(repo.path()).unwrap()
        );
        assert_eq!(remote_config(repo.path()), tracking);
    }

    /// A pull under the person's rule refuses a branch that tracks anything
    /// but origin's branch of its name, and one that tracks nothing, before it
    /// fetches: the branch, the work tree and origin's remote-tracking ref stay
    /// as they were. One that tracks origin's is fast-forwarded.
    #[test]
    fn a_persons_pull_takes_only_origins_branch_of_the_same_name() {
        let tracking = &ELSEWHERE[..3];
        let mut cases: Vec<(&str, &[&[&str]], &str)> = tracking.to_vec();
        cases.push(("tracks nothing", &[], "nothing set to pull from"));
        for (case, settings, said) in cases {
            let (repo, remote) = repo_with_two_remotes();
            // origin's `main` moves on, so a pull would have something to take.
            let other = tempfile::tempdir().unwrap();
            run_git(
                other.path(),
                &[
                    "clone",
                    "-q",
                    "-b",
                    "main",
                    remote.to_string_lossy().as_ref(),
                    ".",
                ],
            );
            run_git(other.path(), &["config", "user.name", "t"]);
            run_git(other.path(), &["config", "user.email", "t@t"]);
            run_git(other.path(), &["commit", "--allow-empty", "-m", "theirs"]);
            run_git(other.path(), &["push", "-q", "origin", "main"]);
            for setting in settings {
                run_git(repo.path(), &[&["config"], *setting].concat());
            }
            let head = head_commit(repo.path()).unwrap();
            let tracked = tip_in(repo.path(), "refs/remotes/origin/main");

            let error = pull_current_branch_with(
                repo.path(),
                &crate::checkout_move::CheckoutMoveGuard::default(),
                TEST_NETWORK_TIMEOUT,
                StartedBy::User,
                RemoteRule::Persons,
            )
            .expect_err(case);

            let said_text = failure_reason(&error).message().to_string();
            assert!(said_text.contains(said), "{case}: {said_text}");
            assert!(
                said_text.contains("nothing was pulled"),
                "{case}: {said_text}"
            );
            assert_eq!(head_commit(repo.path()).unwrap(), head, "{case}");
            assert_eq!(
                tip_in(repo.path(), "refs/remotes/origin/main"),
                tracked,
                "{case}: fetched"
            );
        }

        let (repo, remote) = repo_with_two_remotes();
        run_git(repo.path(), &["push", "-q", "origin", "main"]);
        run_git(repo.path(), &["branch", "--set-upstream-to=origin/main"]);
        let other = tempfile::tempdir().unwrap();
        run_git(
            other.path(),
            &[
                "clone",
                "-q",
                "-b",
                "main",
                remote.to_string_lossy().as_ref(),
                ".",
            ],
        );
        run_git(other.path(), &["config", "user.name", "t"]);
        run_git(other.path(), &["config", "user.email", "t@t"]);
        run_git(other.path(), &["commit", "--allow-empty", "-m", "theirs"]);
        run_git(other.path(), &["push", "-q", "origin", "main"]);
        pull_current_branch_with(
            repo.path(),
            &crate::checkout_move::CheckoutMoveGuard::default(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
            RemoteRule::Persons,
        )
        .unwrap();
        assert_eq!(
            head_commit(repo.path()).unwrap(),
            tip_in(&remote, "refs/heads/main")
        );
    }

    /// The configuration read names the branch after `--`, so a branch called
    /// `--all` is read as a ref: the upstream it has elsewhere refuses the
    /// push by name, and with none it pushes that branch alone.
    #[test]
    fn a_persons_push_reads_an_option_looking_branch_as_a_ref() {
        let repo = init_test_repo();
        let remote = bare_origin(repo.path());
        run_git(repo.path(), &["branch", "unrelated"]);
        run_git(repo.path(), &["update-ref", "refs/heads/--all", "HEAD"]);
        run_git(repo.path(), &["symbolic-ref", "HEAD", "refs/heads/--all"]);
        run_git(repo.path(), &["config", "branch.--all.remote", "origin"]);
        run_git(
            repo.path(),
            &["config", "branch.--all.merge", "refs/heads/elsewhere"],
        );

        let refused = push_with(
            repo.path(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
            RemoteRule::Persons,
        )
        .expect_err("a branch that tracks origin/elsewhere");
        let said = failure_reason(&refused).message().to_string();
        assert!(said.contains("origin/elsewhere"), "{said}");
        assert!(said.contains("nothing was pushed"), "{said}");
        assert_eq!(
            tip_in(&remote, "refs/heads/--all"),
            "",
            "pushed while refused"
        );

        run_git(repo.path(), &["config", "--unset", "branch.--all.remote"]);
        run_git(repo.path(), &["config", "--unset", "branch.--all.merge"]);
        push_with(
            repo.path(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
            RemoteRule::Persons,
        )
        .unwrap();
        assert_eq!(
            tip_in(&remote, "refs/heads/--all"),
            head_commit(repo.path()).unwrap()
        );
        assert_eq!(tip_in(&remote, "refs/heads/unrelated"), "", "fanned out");
    }

    #[test]
    fn create_worktree_existing_branch_fails_when_already_checked_out() {
        let repo = init_test_repo();
        let _wt = add_worktree(repo.path(), "occupied");
        // "occupied" is checked out in _wt: git forbids a second worktree.
        let worktrees_root = repo.path().join("wt-root");
        let result =
            create_worktree_existing_branch(repo.path(), &worktrees_root, "proj", "occupied");
        assert!(result.is_err());
    }

    #[test]
    fn changed_files_folds_an_untracked_directory_into_one_row() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "changes-pane-folder");

        let nested = wt.join("new-folder").join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(
            wt.join("new-folder").join("one.txt"),
            "first line\nsecond line\n",
        )
        .unwrap();
        fs::write(nested.join("two.txt"), "nested line\n").unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();

        assert_eq!(unstaged.len(), 1, "{unstaged:?}");
        let row = &unstaged[0];
        assert_eq!(row.path, "new-folder");
        assert_eq!(row.status, "?");
        assert!(row.is_expandable());
        assert_eq!(row.file_count(), 2);
        // Within the read budget a folder row carries its files' lines, so the
        // recap still counts what was written into a new folder.
        assert_eq!((row.additions, row.deletions, row.binary), (3, 0, false));
    }

    /// An untracked symlink is counted the way git counts it once staged: the
    /// link itself, its target path as one line, never the file it names.
    #[test]
    fn a_symlink_counts_as_git_counts_it_once_staged() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "untracked-link");
        fs::write(wt.join("target.txt"), "one\ntwo\nthree\n").unwrap();
        symlink("target.txt", wt.join("link")).unwrap();

        let ours = untracked_file_stat(&wt.join("link"));

        // What the changes panel shows once the link is staged: git diffs the
        // link itself (its target path as one line), never the file it names.
        worktree_git(&wt)(&["add", "--", "link"]);
        let staged = staged_numstat(&wt.to_string_lossy(), &[]);
        assert_eq!(Some(&ours), staged.get("link"));
        assert_eq!(ours, DiffStat::Text(1, 0));
    }

    /// A FIFO in a folder is not a file to count: opening one to read blocks
    /// until a writer appears, which would stall the whole listing.
    #[test]
    fn a_fifo_is_never_opened_for_counting() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(untracked_file_stat(&fifo));
        });
        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("counting a FIFO must not block");
        assert_eq!(answer, DiffStat::Text(0, 0));
    }

    /// The in-process untracked counting has to answer exactly what the
    /// per-file `git diff --no-index` subprocess answered, because that is what
    /// the changes panel has been showing. git itself is the oracle here: the
    /// fixture covers the shapes that pull the two apart if the rules drift
    /// (a missing trailing newline, an empty file, a NUL, a BOM, an encoding
    /// that is not UTF-8, and a NUL that arrives after the sniff window).
    #[test]
    fn untracked_line_counts_match_what_git_reports() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "untracked-parity");

        let mut late_nul = vec![b'x'; BINARY_SNIFF_BYTES + 10];
        late_nul.push(0);
        let mut early_nul = vec![b'a', b'\n', 0, b'b'];
        early_nul.extend_from_slice(b"\n");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("trailing-newline.txt", b"one\ntwo\n".to_vec()),
            ("no-trailing-newline.txt", b"one\ntwo".to_vec()),
            ("single-line-no-newline.txt", b"only".to_vec()),
            ("empty.txt", Vec::new()),
            ("just-newlines.txt", b"\n\n\n".to_vec()),
            ("early-nul.bin", early_nul),
            ("late-nul.bin", late_nul),
            ("bom.txt", b"\xef\xbb\xbfhello\nworld\n".to_vec()),
            ("latin1.txt", b"caf\xe9\nna\xefve\n".to_vec()),
            ("crlf.txt", b"one\r\ntwo\r\n".to_vec()),
        ];
        for (name, bytes) in &cases {
            fs::write(wt.join(name), bytes).unwrap();
        }

        for (name, _) in &cases {
            let oracle = untracked_file_diff_stat(&wt, name);
            let ours = untracked_file_stat(&wt.join(name));
            match oracle {
                Some(expected) => assert_eq!(
                    ours, expected,
                    "{name}: in-process counting disagrees with git"
                ),
                // git reports no record at all for a file with nothing in it.
                None => assert_eq!(
                    ours,
                    DiffStat::Text(0, 0),
                    "{name}: git had nothing to say, so neither should dux"
                ),
            }
        }
    }

    /// Past the ceiling the untracked rows are still listed in full; only their
    /// line counts are dropped, which is what an empty file already renders as.
    #[test]
    fn untracked_files_past_the_ceiling_are_listed_without_line_counts() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "untracked-ceiling");
        // One more file than the sweep will count lines for. Names are padded
        // so the porcelain's path order is the obvious one.
        let total = UNTRACKED_STATS_MAX_FILES + 1;
        for index in 0..total {
            fs::write(wt.join(format!("f{index:06}.txt")), "one line\n").unwrap();
        }

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();

        assert_eq!(unstaged.len(), total, "every change is listed");
        let counted = unstaged.iter().filter(|f| f.additions > 0).count();
        assert_eq!(
            counted, UNTRACKED_STATS_MAX_FILES,
            "the ceiling bounds the reads, not the rows"
        );
        let last = unstaged.last().expect("a last row");
        assert_eq!(last.status, "?");
        assert_eq!((last.additions, last.deletions, last.binary), (0, 0, false));
    }

    #[test]
    fn changed_files_marks_untracked_binary_files() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "changes-pane-binary");

        fs::write(wt.join("image.bin"), [0_u8, 159, 146, 150]).unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();
        assert_eq!(unstaged.len(), 1);
        let file = &unstaged[0];
        assert_eq!(file.path, "image.bin");
        assert_eq!(file.status, "?");
        assert_eq!(file.additions, 0);
        assert_eq!(file.deletions, 0);
        assert!(file.binary);
    }

    #[test]
    fn parse_status_porcelain_z_handles_untracked_and_spaces() {
        let raw = b"?? spaced name.txt\0";
        let entries = parse_status_porcelain_z(raw);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].index_status, '?');
        assert_eq!(entries[0].worktree_status, '?');
        assert_eq!(entries[0].path, "spaced name.txt");
    }

    #[test]
    fn parse_status_porcelain_z_uses_destination_path_for_renames() {
        let raw = b"R  new name.txt\0old name.txt\0";
        let entries = parse_status_porcelain_z(raw);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].index_status, 'R');
        assert_eq!(entries[0].worktree_status, ' ');
        assert_eq!(entries[0].path, "new name.txt");
        assert_eq!(entries[0].renamed_from.as_deref(), Some("old name.txt"));
    }

    #[test]
    fn parse_status_porcelain_z_reports_no_source_for_an_ordinary_change() {
        let entries = parse_status_porcelain_z(b"M  file.txt\0");

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].renamed_from, None);
    }

    #[test]
    fn changed_files_reports_the_path_a_rename_came_from() {
        let repo = init_test_repo();
        fs::create_dir_all(repo.path().join("src")).unwrap();
        fs::write(repo.path().join("src/old.txt"), "hello\n").unwrap();
        commit_all(repo.path(), "seed");
        fs::create_dir_all(repo.path().join("docs")).unwrap();
        run_git(repo.path(), &["mv", "src/old.txt", "docs/new.txt"]);

        let (staged, _unstaged) = changed_files_for_display(repo.path()).unwrap();
        let moved = staged
            .iter()
            .find(|f| f.path == "docs/new.txt")
            .expect("the rename destination is staged");
        assert_eq!(moved.renamed_from.as_deref(), Some("src/old.txt"));
    }

    #[test]
    fn parse_status_porcelain_z_skips_empty_records() {
        let raw = b"\0M  file.txt\0\0";
        let entries = parse_status_porcelain_z(raw);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "file.txt");
    }

    #[test]
    fn parse_numstat_handles_regular_path_with_spaces() {
        let stats = parse_numstat(b"1\t2\tsp ace.txt\0");
        let stat = stats.get("sp ace.txt").expect("stat present");
        match stat {
            DiffStat::Text(additions, deletions) => {
                assert_eq!((*additions, *deletions), (1, 2));
            }
            DiffStat::Binary => panic!("expected text stat"),
        }
    }

    #[test]
    fn parse_numstat_handles_rename_records() {
        let stats = parse_numstat(b"0\t0\t\0old name.txt\0new name.txt\0");
        let stat = stats.get("new name.txt").expect("stat present");
        match stat {
            DiffStat::Text(additions, deletions) => {
                assert_eq!((*additions, *deletions), (0, 0));
            }
            DiffStat::Binary => panic!("expected text stat"),
        }
    }

    #[test]
    fn parse_numstat_handles_binary_records() {
        let stats = parse_numstat(b"-\t-\tbinary.bin\0");
        assert!(matches!(stats.get("binary.bin"), Some(DiffStat::Binary)));
    }

    /// A repository can mark a path `-diff` in a `.gitattributes`, and
    /// `--numstat` then prints `-\t-` for it exactly as it does for a real
    /// binary (`--text` does not override that; measured on git 2.55). The two
    /// must not end up wearing the same label: the excluded file is text the
    /// diff viewer opens perfectly well.
    #[test]
    fn changed_files_tells_a_diff_excluded_file_apart_from_a_binary() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "diff-excluded");

        fs::write(wt.join(".gitattributes"), "notes.txt -diff\n").unwrap();
        fs::write(wt.join("notes.txt"), "one\ntwo\n").unwrap();
        fs::write(wt.join("image.bin"), [0_u8, 159, 146, 150]).unwrap();
        let out = test_support::git_command()
            .args(["-C", wt.to_string_lossy().as_ref(), "add", "-A"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let out = test_support::git_command()
            .args(["-C", wt.to_string_lossy().as_ref(), "commit", "-m", "seed"])
            .output()
            .unwrap();
        assert!(out.status.success());

        fs::write(wt.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(wt.join("image.bin"), [0_u8, 1, 2, 3, 4]).unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();
        let notes = unstaged
            .iter()
            .find(|f| f.path == "notes.txt")
            .expect("the excluded file is still a row");
        assert!(
            notes.diff_excluded,
            "a path the repository marks -diff is excluded from diffs"
        );
        assert!(!notes.binary, "it is text, not a binary");
        assert_eq!((notes.additions, notes.deletions), (0, 0));

        let image = unstaged
            .iter()
            .find(|f| f.path == "image.bin")
            .expect("the binary is still a row");
        assert!(image.binary, "a real binary is still binary");
        assert!(!image.diff_excluded);
    }

    /// The same split on the STAGED side, which reads its own numstat.
    #[test]
    fn staged_rows_tell_a_diff_excluded_file_apart_from_a_binary() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "diff-excluded-staged");
        let git = worktree_git(&wt);

        fs::write(wt.join(".gitattributes"), "notes.txt -diff\n").unwrap();
        fs::write(wt.join("notes.txt"), "one\n").unwrap();
        fs::write(wt.join("image.bin"), [0_u8, 159, 146, 150]).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed"]);

        fs::write(wt.join("notes.txt"), "one\ntwo\n").unwrap();
        fs::write(wt.join("image.bin"), [0_u8, 7, 7]).unwrap();
        git(&["add", "-A"]);

        let (staged, _unstaged) = changed_files_for_display(&wt).unwrap();
        let notes = staged
            .iter()
            .find(|f| f.path == "notes.txt")
            .expect("the excluded file is staged");
        assert!(notes.diff_excluded);
        assert!(!notes.binary);
        let image = staged
            .iter()
            .find(|f| f.path == "image.bin")
            .expect("the binary is staged");
        assert!(image.binary);
        assert!(!image.diff_excluded);
    }

    /// An unset `diff` attribute is not enough on its own. The `binary` macro
    /// (`*.png binary`) expands to `-diff -merge -text`, so the ordinary way a
    /// repository declares its binaries also answers `unset` (measured on git
    /// 2.55), and calling those files "excluded" would promise a text diff for
    /// a PNG. The content has the last word, on both sides.
    #[test]
    fn the_binary_attribute_macro_leaves_a_real_binary_binary() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "binary-macro");
        let git = worktree_git(&wt);

        fs::write(wt.join(".gitattributes"), "*.png binary\n").unwrap();
        fs::write(wt.join("pic.png"), [b'P', b'N', b'G', 0, 1, b'a']).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed"]);
        fs::write(wt.join("pic.png"), [b'P', b'N', b'G', 0, 1, b'b', b'c']).unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();
        let row = unstaged
            .iter()
            .find(|f| f.path == "pic.png")
            .expect("the png is a row");
        assert!(row.binary, "the binary macro does not make a PNG text");
        assert!(!row.diff_excluded);

        git(&["add", "-A"]);
        let (staged, _unstaged) = changed_files_for_display(&wt).unwrap();
        let row = staged
            .iter()
            .find(|f| f.path == "pic.png")
            .expect("the png is staged");
        assert!(row.binary, "the staged side reads the index blob");
        assert!(!row.diff_excluded);
    }

    /// The other half of the same rule: a path the repository marks `-diff`
    /// outright, whose content holds NUL bytes, is a binary git was told not to
    /// diff. It keeps the binary verdict, because the diff viewer cannot show
    /// it as text either.
    #[test]
    fn a_diff_excluded_path_holding_nul_bytes_stays_binary() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "excluded-but-binary");
        let git = worktree_git(&wt);

        fs::write(wt.join(".gitattributes"), "blob.dat -diff\n").unwrap();
        fs::write(wt.join("blob.dat"), [b'a', 0, b'b']).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed"]);
        fs::write(wt.join("blob.dat"), [b'a', 0, b'b', b'c']).unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();
        let row = unstaged
            .iter()
            .find(|f| f.path == "blob.dat")
            .expect("the blob is a row");
        assert!(row.binary);
        assert!(!row.diff_excluded, "NUL bytes are NUL bytes");

        git(&["add", "-A"]);
        let (staged, _unstaged) = changed_files_for_display(&wt).unwrap();
        let row = staged
            .iter()
            .find(|f| f.path == "blob.dat")
            .expect("the blob is staged");
        assert!(row.binary);
        assert!(!row.diff_excluded);
    }

    /// The sniff reads the side it is asked about: the index blob for a staged
    /// change, the working copy for an unstaged one. A file that is text in the
    /// index and binary on disk is therefore excluded on one side and binary on
    /// the other, in the same sweep.
    #[test]
    fn each_side_sniffs_its_own_content() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "per-side-sniff");
        let git = worktree_git(&wt);

        fs::write(wt.join(".gitattributes"), "notes.txt -diff\n").unwrap();
        fs::write(wt.join("notes.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed"]);

        // Text in the index...
        fs::write(wt.join("notes.txt"), "one\ntwo\n").unwrap();
        git(&["add", "notes.txt"]);
        // ...and NUL-bearing on disk.
        fs::write(wt.join("notes.txt"), [b'o', 0, b'n', b'e']).unwrap();

        let (staged, unstaged) = changed_files_for_display(&wt).unwrap();
        let staged_row = staged
            .iter()
            .find(|f| f.path == "notes.txt")
            .expect("staged row");
        assert!(staged_row.diff_excluded, "the index blob is text");
        assert!(!staged_row.binary);
        let unstaged_row = unstaged
            .iter()
            .find(|f| f.path == "notes.txt")
            .expect("unstaged row");
        assert!(unstaged_row.binary, "the working copy holds a NUL");
        assert!(!unstaged_row.diff_excluded);
    }

    /// A deleted row has no working copy left to sniff, and a file git diffed
    /// always has a blob behind it, so the index answers for it rather than the
    /// row falling back to "binary" for want of a file to open.
    #[test]
    fn a_deleted_excluded_file_is_sniffed_from_the_index() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "excluded-deleted");
        let git = worktree_git(&wt);

        fs::write(wt.join(".gitattributes"), "notes.txt -diff\n").unwrap();
        fs::write(wt.join("notes.txt"), "one\ntwo\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed"]);
        fs::remove_file(wt.join("notes.txt")).unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();
        let row = unstaged
            .iter()
            .find(|f| f.path == "notes.txt")
            .expect("the deleted file is a row");
        assert_eq!(row.status, "D");
        assert!(row.diff_excluded, "rows: {unstaged:?}");
        assert!(!row.binary);
    }

    /// The question is asked only about the rows that have no counts, and only
    /// when there is at least one of them: an ordinary sweep spawns no
    /// check-attr at all.
    #[test]
    fn nothing_is_asked_about_paths_that_came_back_with_counts() {
        let stats = HashMap::from([
            ("counted.txt".to_string(), DiffStat::Text(3, 1)),
            ("countless.bin".to_string(), DiffStat::Binary),
        ]);

        assert_eq!(
            countless_paths(&[&stats]),
            vec!["countless.bin".to_string()]
        );
        assert_eq!(
            countless_paths(&[&HashMap::from([(
                "counted.txt".to_string(),
                DiffStat::Text(3, 1),
            )])]),
            Vec::<String>::new()
        );
    }

    /// The staged and unstaged maps can name the same countless path, and the
    /// batch asks about it once.
    #[test]
    fn countless_paths_are_deduplicated_across_the_two_numstat_maps() {
        let unstaged = HashMap::from([("both.txt".to_string(), DiffStat::Binary)]);
        let staged = HashMap::from([
            ("both.txt".to_string(), DiffStat::Binary),
            ("other.txt".to_string(), DiffStat::Binary),
        ]);

        assert_eq!(
            countless_paths(&[&unstaged, &staged]),
            vec!["both.txt".to_string(), "other.txt".to_string()]
        );
    }

    /// check-attr answers three NUL-delimited fields per path, and a path can
    /// hold a space, a quote and non-ASCII. Only `unset` means excluded:
    /// `unspecified`, `set` and a named diff driver all leave a countless row
    /// saying binary.
    #[test]
    fn parse_check_attr_z_collects_only_the_unset_paths() {
        let raw: &[u8] = b"a b\"c\xc3\xa9.txt\0diff\0unset\0plain.bin\0diff\0unspecified\0set.txt\0diff\0set\0driver.txt\0diff\0odf\0";

        let excluded = parse_check_attr_z(raw);

        assert_eq!(
            excluded,
            HashSet::from(["a b\"c\u{e9}.txt".to_string()]),
            "only an unset diff attribute excludes a path"
        );
    }

    /// A truncated answer (a killed check-attr) is read as far as it goes and
    /// never panics or misaligns the fields it did get.
    #[test]
    fn parse_check_attr_z_ignores_a_truncated_trailing_record() {
        let raw: &[u8] = b"done.txt\0diff\0unset\0half.txt\0diff\0";

        assert_eq!(
            parse_check_attr_z(raw),
            HashSet::from(["done.txt".to_string()])
        );
    }

    /// End to end over a real repository, for the path shape the parser test
    /// asserts on: a space, a quote and a non-ASCII character in one name.
    #[test]
    fn a_diff_excluded_path_with_awkward_bytes_is_classified() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "diff-excluded-awkward");
        let name = "a b\"c\u{e9}.txt";
        let git = worktree_git(&wt);

        // The pattern is C-quoted, which is how a .gitattributes carries a name
        // with a space or a quote in it.
        fs::write(
            wt.join(".gitattributes"),
            "\"a b\\\"c\\303\\251.txt\" -diff\n",
        )
        .unwrap();
        fs::write(wt.join(name), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed"]);
        fs::write(wt.join(name), "one\ntwo\n").unwrap();

        let (_staged, unstaged) = changed_files_for_display(&wt).unwrap();
        let row = unstaged
            .iter()
            .find(|f| f.path == name)
            .expect("the awkward path is a row");
        assert!(row.diff_excluded, "rows: {unstaged:?}");
        assert!(!row.binary);
    }

    #[test]
    fn parse_status_porcelain_z_skips_non_utf8_paths() {
        // 0xFF is invalid as a UTF-8 start byte. Lossy conversion would
        // produce a U+FFFD-substituted string that no longer matches the
        // real on-disk file when used as a stage/discard identifier.
        let raw: &[u8] = b"M  good.txt\0?? \xFFbad.txt\0M  also-good.txt\0";
        let entries = parse_status_porcelain_z(raw);

        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["good.txt", "also-good.txt"]);
    }

    #[test]
    fn parse_status_porcelain_z_keeps_iterator_aligned_after_invalid_rename() {
        // A rename whose destination path is not UTF-8 must still consume
        // its trailing source-path record so the next status entry parses
        // at the correct position.
        let raw: &[u8] = b"R  \xFFnew.txt\0old.txt\0M  next.txt\0";
        let entries = parse_status_porcelain_z(raw);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "next.txt");
        assert_eq!(entries[0].index_status, 'M');
    }

    #[test]
    fn parse_numstat_skips_non_utf8_paths() {
        // Path bytes after the second tab include 0xFF which is invalid UTF-8.
        // Without strict parsing, the lookup key would be a corrupted string
        // that would never match downstream `file.path` comparisons.
        let stats = parse_numstat(b"1\t2\t\xFFbad.txt\0");
        assert!(stats.is_empty());
    }

    /// An empty map is exactly what `unstaged_numstat` returns when the tracked
    /// `git diff --numstat` could not be run or exited non-zero. The untracked
    /// counts are read in this process, so they must survive that failure.
    ///
    /// The failure is reproduced by handing the pure applier the map the failure
    /// produces rather than by breaking git: every deterministic way to make
    /// `git diff` fail in a worktree also fails the `git status` call that runs
    /// before it, which returns early and never reaches this code at all.
    #[test]
    fn untracked_line_counts_survive_a_failed_tracked_diff() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("new.txt"), "one\ntwo\nthree\n").unwrap();

        let mut unstaged = vec![
            ChangedFile {
                status: "?".to_string(),
                path: "new.txt".to_string(),
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind: crate::model::ChangedFileKind::File,
                non_utf8_name: false,
            },
            ChangedFile {
                status: "M".to_string(),
                path: "tracked.txt".to_string(),
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind: crate::model::ChangedFileKind::File,
                non_utf8_name: false,
            },
        ];

        apply_unstaged_stats(
            dir.path(),
            &mut unstaged,
            &HashMap::new(),
            &HashSet::new(),
            UNTRACKED_STATS_MAX_FILES,
        );

        assert_eq!(
            (unstaged[0].additions, unstaged[0].deletions),
            (3, 0),
            "the untracked file is counted in process and owes git nothing"
        );
        assert_eq!(
            (unstaged[1].additions, unstaged[1].deletions),
            (0, 0),
            "the tracked row is the only thing a tracked-diff failure costs"
        );
    }

    /// The other half of the same split: a tracked diff that DID answer fills
    /// its own rows and leaves the untracked arm to the in-process read.
    #[test]
    fn a_tracked_diff_that_answers_fills_only_its_own_rows() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("new.txt"), "one\ntwo\n").unwrap();

        let mut unstaged = vec![
            ChangedFile {
                status: "?".to_string(),
                path: "new.txt".to_string(),
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind: crate::model::ChangedFileKind::File,
                non_utf8_name: false,
            },
            ChangedFile {
                status: "M".to_string(),
                path: "tracked.txt".to_string(),
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind: crate::model::ChangedFileKind::File,
                non_utf8_name: false,
            },
        ];
        let tracked = HashMap::from([("tracked.txt".to_string(), DiffStat::Text(7, 4))]);

        apply_unstaged_stats(
            dir.path(),
            &mut unstaged,
            &tracked,
            &HashSet::new(),
            UNTRACKED_STATS_MAX_FILES,
        );

        assert_eq!((unstaged[0].additions, unstaged[0].deletions), (2, 0));
        assert_eq!((unstaged[1].additions, unstaged[1].deletions), (7, 4));
    }

    #[test]
    fn changed_files_uses_destination_path_for_staged_rename() {
        let repo = init_test_repo();
        let wt = add_worktree(repo.path(), "rename-status");

        fs::write(wt.join("old name.txt"), "hello\n").unwrap();
        run_git(&wt, &["add", "old name.txt"]);
        run_git(&wt, &["commit", "-m", "add file"]);
        run_git(&wt, &["mv", "old name.txt", "new name.txt"]);

        let (staged, unstaged) = changed_files_for_display(&wt).unwrap();

        assert!(unstaged.is_empty());
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].path, "new name.txt");
        assert_eq!(staged[0].status, "R");
    }

    #[derive(serde::Deserialize)]
    struct AgentNameFixture {
        cases: Vec<AgentNameCase>,
    }

    #[derive(serde::Deserialize)]
    struct AgentNameCase {
        name: String,
        valid: bool,
        git_accepts: Option<bool>,
    }

    /// Every shared vector is answered the same by the pure rule and by git
    /// itself, apart from the cases the fixture records dux refusing on
    /// purpose. Git is asked inside a repository, as a branch create would be;
    /// there `--branch` turns a shorthand like `@{-1}` into the branch it
    /// stands for, so a name counts as accepted only when git prints it back
    /// unchanged.
    #[test]
    fn agent_names_are_exactly_the_names_git_accepts_as_branches() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/agent_name_cross_language.json");
        let fixture: AgentNameFixture =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let repo = init_test_repo();
        for case in fixture.cases {
            let out = test_support::git_command()
                .args(["check-ref-format", "--branch", &case.name])
                .current_dir(repo.path())
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .unwrap();
            let git_says = out.status.success()
                && out.stdout.strip_suffix(b"\n") == Some(case.name.as_bytes());
            assert_eq!(
                git_says,
                case.git_accepts.unwrap_or(case.valid),
                "git and the fixture on {:?}",
                case.name
            );
            assert_eq!(
                is_valid_agent_name(&case.name),
                case.valid,
                "the rule on {:?}",
                case.name
            );
        }
    }

    #[test]
    fn a_new_agents_folder_is_its_name_flattened() {
        let repo = init_test_repo();
        let worktrees_root = repo.path().join("agents");
        let name = "dependabot/cargo/tray-icon-0.26.1";
        let (branch, path) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            None,
            Some(name),
        )
        .unwrap();
        assert_eq!(branch, name);
        assert_eq!(current_branch_opt(&path).unwrap().as_deref(), Some(name));
        assert!(path.ends_with("proj/dependabot-cargo-tray-icon-0-26-1"));

        // Letters outside English stay, and such a name always ends in a hash
        // of the raw name, so spellings macOS treats as one folder (here a
        // precomposed and a decomposed Hangul syllable) get different ones.
        let folder = agent_folder_name("日本語/テスト");
        assert!(folder.starts_with("日本語-テスト-"), "{folder}");
        assert_ne!(agent_folder_name("日本語"), agent_folder_name("中文字"));
        assert_ne!(
            agent_folder_name("\u{ac01}-x"),
            agent_folder_name("\u{1100}\u{1161}\u{11a8}/x")
        );
        // Each non-ASCII character counts as 4 toward the limit, because a
        // macOS file name is measured decomposed: this one is 199 bytes but
        // must still be cut.
        let greek = format!("{}/{}", "\u{390}".repeat(50), "\u{390}".repeat(49));
        let folder = agent_folder_name(&greek);
        let units: usize = folder
            .chars()
            .map(|ch| if ch.is_ascii() { 1 } else { 4 })
            .sum();
        assert!(units <= 200, "{units}: {folder}");

        // A long name is cut below the file-name limit and keeps a hash of the
        // whole name, so two long names that share their start stay apart.
        let long = |tail: &str| format!("{}{tail}", "deps/".repeat(80));
        let (branch, path) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            None,
            Some(&long("a")),
        )
        .unwrap();
        assert_eq!(branch, long("a"));
        let folder = path.file_name().unwrap().len();
        assert!(folder < 255, "{folder} bytes");
        assert_ne!(agent_folder_name(&long("a")), agent_folder_name(&long("b")));
    }

    #[test]
    fn create_worktree_uses_custom_name() {
        let repo = init_test_repo();
        let worktrees_root = repo.path().join("agents");
        let (branch, path) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            None,
            Some("my-agent"),
        )
        .unwrap();
        assert_eq!(branch, "my-agent");
        assert!(path.ends_with("proj/my-agent"));
        assert!(path.exists());
    }

    #[test]
    fn create_worktree_generates_name_when_none() {
        let repo = init_test_repo();
        let worktrees_root = repo.path().join("agents");
        let (branch, path) =
            create_worktree_from_start_point(repo.path(), &worktrees_root, "proj", None, None)
                .unwrap();
        // Auto-generated names contain a dash (docker-style petname).
        assert!(branch.contains('-'), "expected dash in '{branch}'");
        assert!(path.exists());
    }

    #[test]
    fn create_worktree_from_start_point_uses_custom_name() {
        let repo = init_test_repo();
        let source = add_worktree(repo.path(), "src-branch");
        fs::write(source.join("marker.txt"), "data\n").unwrap();
        commit_all(&source, "add marker");
        let source_head = head_commit(&source).unwrap();

        let worktrees_root = repo.path().join("forks");
        let (branch, forked) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            Some(&source_head),
            Some("my-fork"),
        )
        .unwrap();

        assert_eq!(branch, "my-fork");
        assert!(forked.ends_with("proj/my-fork"));
        assert_eq!(head_commit(&forked).unwrap(), source_head);
    }

    #[test]
    fn create_worktree_from_start_point_uses_named_base_branch() {
        let repo = init_test_repo();
        let feature = add_worktree(repo.path(), "feature");
        fs::write(feature.join("feature.txt"), "feature\n").unwrap();
        commit_all(&feature, "add feature marker");

        let main_head = head_commit(repo.path()).unwrap();
        let worktrees_root = repo.path().join("agents");
        let (_branch, agent) = create_worktree_from_start_point(
            repo.path(),
            &worktrees_root,
            "proj",
            Some("main"),
            Some("agent-from-main"),
        )
        .unwrap();

        assert_eq!(head_commit(&agent).unwrap(), main_head);
        assert!(!agent.join("feature.txt").exists());
    }

    // ── agent_name_char_map tests ───────────────────────────────

    #[test]
    fn the_name_field_turns_a_space_into_a_dash_and_refuses_what_git_never_takes() {
        assert_eq!(agent_name_char_map("a", 1, ' '), Some('-'));
        for ch in ['~', '^', ':', '?', '*', '[', '\\', '\t', '\u{7f}'] {
            assert_eq!(agent_name_char_map("a", 1, ch), None, "{ch:?}");
        }
        for ch in ['.', '@', '+', '/', 'é', '{'] {
            assert_eq!(agent_name_char_map("a", 1, ch), Some(ch), "{ch:?}");
        }
    }

    #[test]
    fn parse_github_ssh_url() {
        assert_eq!(
            parse_github_owner_repo("git@github.com:octocat/Hello-World.git"),
            Some("octocat/Hello-World".to_string()),
        );
    }

    #[test]
    fn parse_github_ssh_url_no_git_suffix() {
        assert_eq!(
            parse_github_owner_repo("git@github.com:octocat/Hello-World"),
            Some("octocat/Hello-World".to_string()),
        );
    }

    #[test]
    fn parse_github_https_url() {
        assert_eq!(
            parse_github_owner_repo("https://github.com/octocat/Hello-World.git"),
            Some("octocat/Hello-World".to_string()),
        );
    }

    #[test]
    fn parse_github_https_url_no_git_suffix() {
        assert_eq!(
            parse_github_owner_repo("https://github.com/octocat/Hello-World"),
            Some("octocat/Hello-World".to_string()),
        );
    }

    #[test]
    fn parse_github_url_non_github() {
        assert_eq!(
            parse_github_owner_repo("git@gitlab.com:owner/repo.git"),
            None,
        );
    }

    /// The input to this parser comes only from `git remote get-url`, never from
    /// a browser address bar, and to git the whole path is the repository path,
    /// so `/octocat/Hello-World/tree/main` addresses a repository that is not
    /// `octocat/Hello-World`. A wrong repository name (handed to `gh` as
    /// `--repo`) is worse than no repository name.
    #[test]
    fn parse_github_url_rejects_extra_path_segments_on_every_family() {
        for url in [
            "https://github.com/octocat/Hello-World/tree/main",
            "http://github.com/octocat/Hello-World/tree/main",
            "github.com:octocat/Hello-World/tree/main",
            "ssh://github.com/octocat/Hello-World/tree/main",
            "git@github.com:octocat/Hello-World/tree/main",
        ] {
            assert_eq!(parse_github_owner_repo(url), None, "{url}");
        }
    }

    /// The `url` crate follows the WHATWG URL spec, which DELETES every
    /// embedded tab, newline and carriage return before parsing. Git does no
    /// such thing, so `ssh://git<LF>hub.com/o/r` is a host git would never call
    /// GitHub, and normalising it into `github.com` would MANUFACTURE a match
    /// and query GitHub about a repository from a remote that is not GitHub.
    #[test]
    fn parse_github_remote_rejects_embedded_control_characters() {
        for url in [
            "ssh://git\nhub.com/octocat/Hello-World",
            "ssh://git\thub.com/octocat/Hello-World",
            "ssh://git\rhub.com/octocat/Hello-World",
            "https://git\nhub.com/octocat/Hello-World",
            "git@git\nhub.com:octocat/Hello-World",
            "git\nhub.com:octocat/Hello-World",
            "ssh://github.com/octocat/Hello\u{7f}World",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url:?}");
        }
    }

    /// The parser consumes its input EXACTLY, with no trimming: a remote really
    /// can hold edge whitespace, and `" ssh://github.com/o/r "` is not a GitHub
    /// remote, it is a remote whose host git would look up with a space in it.
    #[test]
    fn parse_github_remote_consumes_its_input_exactly() {
        for url in [
            " ssh://github.com/octocat/Hello-World",
            "ssh://github.com/octocat/Hello-World ",
            " ssh://github.com/octocat/Hello-World ",
            "\tssh://github.com/octocat/Hello-World",
            "ssh://github.com/octocat/Hello-World\t",
            " git@github.com:octocat/Hello-World.git",
            "github.com:octocat/Hello-World ",
            "",
            " ",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url:?}");
        }
    }

    /// The one place trimming is legitimate is the process boundary, and only
    /// for what git actually appends: a single output record terminator, which
    /// on this project's platforms (macOS and Linux, Unix throughout) is
    /// exactly one `\n` and nothing else. Anything else in git's output is part
    /// of the remote and must reach the parser intact.
    #[test]
    fn github_remote_from_git_output_removes_only_the_record_terminator() {
        let expected = Some(GitHubRemote {
            host: "github.com".to_string(),
            owner_repo: "octocat/Hello-World".to_string(),
        });
        for stdout in [
            "ssh://github.com/octocat/Hello-World.git\n",
            // git's output is read the same way when the terminator is absent.
            "ssh://github.com/octocat/Hello-World.git",
        ] {
            assert_eq!(
                github_remote_from_git_output(stdout.as_bytes()),
                expected,
                "{stdout:?}",
            );
        }
        for stdout in [
            // A space before the terminator is part of the remote.
            "ssh://github.com/octocat/Hello-World.git \n",
            "ssh://github.com/octocat/Hello-World.git\t\n",
            " ssh://github.com/octocat/Hello-World.git\n",
            // Only ONE terminator comes off; the rest is a control character.
            "ssh://github.com/octocat/Hello-World.git\n\n",
            "ssh://github.com/octocat/Hello-World.git\r\r\n",
            // A carriage return before the terminator is DATA, not part of the
            // terminator: git does not write CRLF line endings on macOS or Linux.
            // What really produces this output is a remote whose own path ends in
            // a carriage return (an `url.*.insteadOf` replacement ending in one
            // is enough), where git appended only the `\n`. Stripping the `\r`
            // too would delete a byte of the remote, so exactly one `\n` comes
            // off and the surviving control character is refused like any other.
            "ssh://github.com/octocat/Hello-World.git\r\n",
        ] {
            assert_eq!(
                github_remote_from_git_output(stdout.as_bytes()),
                None,
                "{stdout:?}"
            );
        }
        // Bytes that are not UTF-8 are not lossily substituted into a name: a
        // replacement character is neither a control nor whitespace, so it would
        // survive into a `--repo` argument.
        assert_eq!(
            github_remote_from_git_output(b"ssh://github.com/octocat/Hello\xffWorld\n"),
            None,
        );
    }

    /// The `url` crate treats a backslash as a path separator under http(s), so
    /// the crate and the hand-written raw-path scan disagreed about where the
    /// path starts: for `https://github.com\ignored/o/r` the crate reported the
    /// host `github.com` while the raw scan skipped `\ignored` and answered
    /// `o/r`. Two parsers disagreeing about component boundaries is the whole
    /// hazard, and neither a GitHub owner nor a repository name can hold a
    /// backslash, so one is refused outright wherever it appears.
    #[test]
    fn parse_github_remote_rejects_a_raw_backslash() {
        for url in [
            r"https://github.com\ignored/octocat/Hello-World",
            r"http://github.com\ignored/octocat/Hello-World",
            r"ssh://github.com\ignored/octocat/Hello-World",
            r"ssh://github.com/octocat\Hello-World",
            r"git@github.com:octocat\Hello-World.git",
            r"github.com:octocat\Hello-World",
            r"C:\repo",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// A decoded slash is refused wherever it appears, boundaries included: the
    /// syntactic slashes come off BEFORE decoding, exactly one at each end, and
    /// each remaining raw segment is decoded on its own, so a decoded slash
    /// cannot be trimmed away and cannot pass as a separator either (`/%2Fo/r`
    /// does not answer `o/r`).
    #[test]
    fn parse_github_remote_refuses_decoded_separators_at_the_path_boundaries() {
        for url in [
            // A decoded leading separator is not the syntactic one.
            "ssh://github.com/%2Foctocat/Hello-World",
            "https://github.com/%2Foctocat/Hello-World",
            // A decoded trailing separator is not the trailing raw slash the
            // parser tolerates.
            "ssh://github.com/octocat/Hello-World%2F",
            "https://github.com/octocat/Hello-World.git%2F",
            // And one in the middle.
            "ssh://github.com/octocat/Hello-World%2Fextra",
            // An empty component is an empty component however it arrives.
            "ssh://github.com/octocat/Hello-World//",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
        // One trailing RAW slash is still tolerated, and still comes off before
        // the `.git` suffix is matched.
        for url in [
            "ssh://github.com/octocat/Hello-World.git/",
            "https://github.com/octocat/Hello-World.git/",
            "github.com:octocat/Hello-World.git/",
        ] {
            assert_eq!(
                parse_github_remote(url),
                Some(GitHubRemote {
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                }),
                "{url}",
            );
        }
    }

    /// An ssh or git port is the ssh service's port, not the API's, so dropping
    /// it is right. An http(s) port is part of the server endpoint, and `gh`
    /// cannot express one at all: it refuses a colon in a hostname and builds
    /// fixed API URLs. Keeping the host and discarding the port would send the
    /// query to a DIFFERENT server than the remote names, so it is refused. A
    /// port written out that is the scheme's own default names no other server
    /// and is accepted.
    #[test]
    fn parse_github_remote_rejects_a_non_default_http_port() {
        let github = Some(GitHubRemote {
            host: "github.com".to_string(),
            owner_repo: "octocat/Hello-World".to_string(),
        });
        for url in [
            "https://github.com:443/octocat/Hello-World.git",
            "http://github.com:80/octocat/Hello-World.git",
            // ssh and git transports keep dropping their port.
            "ssh://git@github.com:2222/octocat/Hello-World.git",
            "git://github.com:9418/octocat/Hello-World.git",
            "git+ssh://github.com:2222/octocat/Hello-World.git",
        ] {
            assert_eq!(parse_github_remote(url), github, "{url}");
        }
        for url in [
            "https://github.com:8443/octocat/Hello-World.git",
            "http://github.com:8080/octocat/Hello-World.git",
            "https://github.com:80/octocat/Hello-World.git",
            "http://github.com:443/octocat/Hello-World.git",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// `Url::path()` drops `?query` and `#fragment`, and canonicalises `.` and
    /// `..` segments. For a git remote none of that is true: those characters
    /// and segments are ordinary parts of the repository path, so the answer
    /// would silently name a DIFFERENT repository. dux reads the raw path out of
    /// the input instead of the parser's normalised one.
    #[test]
    fn parse_github_remote_does_not_let_the_url_parser_retarget_the_repository() {
        for url in [
            // `?`/`#` are part of the path to git, so these are not `o/r`.
            "ssh://github.com/octocat/Hello-World?x",
            "ssh://github.com/octocat/Hello-World#x",
            "https://github.com/octocat/Hello-World?x",
            // Dot segments are ordinary path components to git; the parser
            // would collapse these onto a repository the remote never named.
            "ssh://github.com/octocat/../Hello-World/x",
            "ssh://github.com/octocat/Hello-World/../../a/b",
            "ssh://github.com/./octocat/Hello-World/x",
            "ssh://github.com/octocat/%2E%2E/Hello-World/x",
            "https://github.com/octocat/../Hello-World/x",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// A `.` or `..` component is not a repository, in any family, however it is
    /// spelled.
    #[test]
    fn parse_github_remote_rejects_dot_path_components() {
        for url in [
            "ssh://github.com/octocat/..",
            "ssh://github.com/../Hello-World",
            "ssh://github.com/octocat/%2E%2E",
            "ssh://github.com/octocat/.",
            "github.com:octocat/..",
            "github.com:../Hello-World",
            "ssh://github.com/octocat/...git",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// Percent-decoding happens after parsing, so a decoded control character
    /// lands inside the owner or repository name and is handed straight to `gh`
    /// as a `--repo` argument. Emptiness was the only thing checked.
    #[test]
    fn parse_github_remote_rejects_decoded_control_characters_and_whitespace() {
        for url in [
            "ssh://github.com/octocat/Hello%00World",
            "ssh://github.com/octocat/Hello%0AWorld",
            "ssh://github.com/octo%09cat/Hello-World",
            "https://github.com/octocat/Hello%0DWorld",
            // C1 controls, which arrive as two percent-encoded UTF-8 bytes.
            "ssh://github.com/octocat/Hello%C2%85World",
            // Whitespace is not a GitHub name character either, and a space in
            // a command argument is its own hazard.
            "ssh://github.com/octocat/Hello%20World",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// `git+ssh://` and `ssh+git://` are valid git URL schemes that invoke SSH
    /// exactly as `ssh://` does, so they parse the same way.
    #[test]
    fn parse_github_remote_accepts_the_ssh_scheme_aliases() {
        for url in [
            "git+ssh://github.com/octocat/Hello-World.git",
            "ssh+git://git@github.com/octocat/Hello-World.git",
        ] {
            assert_eq!(
                parse_github_remote(url),
                Some(GitHubRemote {
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                }),
                "{url}",
            );
        }
        // The ssh aliases are the whole of the addition: ftp/ftps stay refused.
        assert_eq!(
            parse_github_remote("ftps://github.com/octocat/Hello-World"),
            None,
        );
    }

    /// A percent-encoded authority moves the boundary git splits the address
    /// on for the ssh-style transports, and the parsed answer cannot show it.
    ///
    /// Measured with a stub `GIT_SSH_COMMAND` that prints the arguments git
    /// hands ssh. For `ssh://user%2F@github.com/octocat/Hello-World.git` git
    /// runs `ssh user git-upload-pack '/@github.com/octocat/Hello-World.git'`:
    /// it decodes first and splits afterwards, so the host is `user` and the
    /// repository path is the rest. `ssh://git%2Fhub.com/o/r` becomes host
    /// `git`, path `/hub.com/o/r` the same way. The native protocol behaves
    /// identically: `GIT_TRACE=1 git ls-remote git://us%2Fer@host.invalid/o/r`
    /// reports `unable to look up us (port 9418)`. The `url` crate reports
    /// `github.com` for all of them, and the decoded-slash check only ever sees
    /// the path, so dux answered with a repository on a host the remote does
    /// not address.
    ///
    /// This covers the ssh-style transports ONLY. See the companion test for
    /// http(s), where the same shape is harmless and is accepted.
    #[test]
    fn parse_github_remote_refuses_a_percent_encoded_authority_on_ssh_style_transports() {
        for url in [
            // The encoded slash sits in the user part.
            "ssh://user%2F@github.com/octocat/Hello-World.git",
            "ssh://user%2F@github.com/o/r.git",
            "git+ssh://user%2F@github.com/o/r",
            "ssh+git://user%2F@github.com/o/r",
            "git://user%2F@github.com/o/r",
            "git://user%2F@github.com/o/r.git",
            // And in the host itself.
            "ssh://git%2Fhub.com/o/r",
            "ssh://git@git%2Fhub.com/o/r",
            // An encoding that decodes to nothing structural is refused too:
            // dux cannot reproduce git's decode-then-split order from the
            // crate's already-split output, so it declines to guess at all.
            "ssh://git%40github.com/o/r",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
        // The ordinary spelling is untouched.
        assert_eq!(
            parse_github_remote("ssh://git@github.com/o/r.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
            }),
        );
    }

    /// Under http and https a percent in the authority is harmless, so it is
    /// accepted. This is the asymmetry, and it is measured rather than assumed.
    ///
    /// Git hands an http(s) remote to curl, which separates the authority from
    /// the path FIRST and decodes each piece afterwards, the opposite order
    /// from the ssh-style transports. So the escape never moves the boundary:
    ///
    /// ```text
    /// git ls-remote 'https://user%2Fx@nonexistent-host.invalid/o/r'
    ///   -> unable to access 'https://nonexistent-host.invalid/o/r/'
    /// git ls-remote 'https://u:p%40ss@nonexistent-host.invalid/o/r'
    ///   -> unable to access 'https://nonexistent-host.invalid/o/r/'
    /// ```
    ///
    /// Both reach the host the address names, with the path the address names,
    /// which is exactly what the `url` crate reports. Refusing these was the
    /// cost of the ssh rule being applied to every scheme, and it refused an
    /// ordinary web remote carrying credentials with an escaped character in
    /// the password, which is a real thing users have.
    #[test]
    fn parse_github_remote_accepts_a_percent_encoded_authority_on_web_transports() {
        let github = || {
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
            })
        };
        for url in [
            // An escape inside the password.
            "https://user:p%40ss@github.com/o/r.git",
            "http://u:p%40ss@github.com/o/r",
            // An escaped slash in the user part does NOT move the boundary
            // here, per the measurement above, so it is not a hole.
            "https://user%2Fx@github.com/o/r.git",
            "http://user%2F@github.com/o/r.git",
        ] {
            assert_eq!(parse_github_remote(url), github(), "{url}");
        }
        // An escape in the HOST is still handled identically by both, so
        // nothing has to be refused on dux's side to keep them agreeing. curl
        // decodes the host and rejects a decoded `/` outright ("URL rejected:
        // Bad hostname" for `https://git%2Fhub.com/o/r`), which is what the
        // `url` crate does too, so this stays refused for its own reason.
        assert_eq!(parse_github_remote("https://git%2Fhub.com/o/r"), None);
        // And a decoded escape that IS a legal host character resolves the
        // same way in both: `git ls-remote https://nonexistent-host%2Einvalid/o/r`
        // reports `Could not resolve host: nonexistent-host.invalid`.
        assert_eq!(parse_github_remote("https://github%2Ecom/o/r"), github());
    }

    /// Git's native protocol has no user component, so a `user@` in a `git://`
    /// authority is part of the HOST.
    ///
    /// Measured: `GIT_TRACE=1 git ls-remote git://user@github.com/octocat/Hello-World.git`
    /// reports `unable to look up user@github.com (port 9418)`. The `url`
    /// crate reads the same string by the generic URL grammar, reports the host
    /// `github.com` and throws `user@` away as userinfo, so dux answered with a
    /// GitHub repository for a remote that never names github.com.
    ///
    /// This is scheme-specific on purpose. Git's ssh URL syntax DOES have a
    /// user component (`ssh://user@host/path` is the documented spelling), and
    /// `git+ssh`/`ssh+git` are the same transport, so a user is legitimate
    /// there. Under http(s) userinfo is legitimate credentials, already dropped
    /// as such. Only the native protocol lacks the component.
    #[test]
    fn parse_github_remote_refuses_a_user_in_a_native_git_url() {
        assert_eq!(
            parse_github_remote("git://user@github.com/octocat/Hello-World.git"),
            None,
        );
        let github = |owner_repo: &str| {
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
            })
        };
        // The native protocol without a user, and every scheme whose syntax
        // really does carry one, keep working.
        for url in [
            "git://github.com/o/r.git",
            "ssh://user@github.com/o/r.git",
            "git+ssh://user@github.com/o/r.git",
            "ssh+git://user@github.com/o/r.git",
            "https://user:token@github.com/o/r.git",
        ] {
            assert_eq!(parse_github_remote(url), github("o/r"), "{url}");
        }
    }

    /// Git matches a URL scheme CASE SENSITIVELY. It compares the literal text
    /// before the `://` against its own lowercase table, and anything else is
    /// taken as the name of a remote helper, so an uppercase spelling does not
    /// select the transport it looks like.
    ///
    /// MEASURED, git 2.55.0, with a stub `GIT_SSH_COMMAND` that prints its argv
    /// and a `.invalid` host so nothing leaves the machine:
    ///
    /// ```text
    /// $ git ls-remote ssh://git@nonexistent-host.invalid/o/r
    /// SSH-INVOKED argv: git@nonexistent-host.invalid git-upload-pack '/o/r'
    /// $ git ls-remote SSH://git@nonexistent-host.invalid/o/r
    /// git: 'remote-SSH' is not a git command. See 'git --help'.
    /// fatal: remote helper 'SSH' aborted session
    /// ```
    ///
    /// `Ssh://`, `HTTPS://`, `GIT://` and `Git+SSH://` all fail the same way,
    /// each naming its own missing `git-remote-<as-written>` helper. So dux used
    /// to answer host `github.com`, repository `o/r` for an address git cannot
    /// connect with at all.
    ///
    /// The HOST stays case insensitive, because git really does ignore host
    /// case: `ssh://NONEXISTENT-HOST.INVALID/o/r` reaches ssh as
    /// `NONEXISTENT-HOST.INVALID git-upload-pack '/o/r'`, and
    /// `git@NonExistent-Host.Invalid:o/r.git` reaches it too. Only the scheme is
    /// case sensitive.
    #[test]
    fn parse_github_remote_refuses_a_scheme_spelled_in_the_wrong_case() {
        for url in [
            "SSH://git@github.com/o/r",
            "Ssh://git@github.com/o/r",
            "HTTPS://github.com/o/r",
            "Https://github.com/o/r",
            "GIT://github.com/o/r",
            "Git+SSH://github.com/o/r",
            "SSH+GIT://github.com/o/r",
            "HTTP://github.com/o/r",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
        // The host really is case insensitive, in every family, and stays so.
        let github = |owner_repo: &str| {
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
            })
        };
        for url in [
            "ssh://GITHUB.COM/o/r",
            "ssh://git@GitHub.com/o/r",
            "git@GitHub.com:o/r.git",
            "https://GitHub.COM/o/r.git",
        ] {
            assert_eq!(parse_github_remote(url), github("o/r"), "{url}");
        }
        // `GitHub.com/o/r` is not in this accept list: git reads a value with no
        // scheme and no colon as a relative LOCAL PATH, in any case. See
        // `parse_github_remote_refuses_a_bare_host_and_path` for the measurement.
        assert_eq!(parse_github_remote("GitHub.com/o/r"), None);
    }

    /// `<transport>::<address>` is git's EXPLICIT remote-helper syntax, which
    /// takes precedence over everything else. It is not the scp-like shorthand,
    /// and there is no host and no `owner/repo` in it for dux to report.
    ///
    /// MEASURED, git 2.55.0, same stub ssh and `.invalid` host:
    ///
    /// ```text
    /// $ git ls-remote nonexistent-host.invalid::o/r
    /// git: 'remote-nonexistent-host.invalid' is not a git command.
    /// fatal: remote helper 'nonexistent-host.invalid' aborted session
    /// $ git ls-remote nonexistent-host.invalid::
    /// git: 'remote-nonexistent-host.invalid' is not a git command.
    /// fatal: remote helper 'nonexistent-host.invalid' aborted session
    /// $ git ls-remote nonexistent-host.invalid:o/r
    /// SSH-INVOKED argv: nonexistent-host.invalid git-upload-pack 'o/r'
    /// ```
    ///
    /// Reading the first of those as scp-like would answer host `github.com`,
    /// repository `:o/r`: a host git never contacts, and an owner with a stray
    /// colon on it.
    ///
    /// The `user@` spelling is refused too, but for a measurably DIFFERENT
    /// reason, and the difference is worth stating so nobody rediscovers it as a
    /// contradiction. Git requires a helper name to be made of URL-scheme
    /// characters, and `@` is not one, so `git@nonexistent-host.invalid::o/r` is
    /// NOT a helper invocation: it reaches ssh as
    /// `git@nonexistent-host.invalid git-upload-pack ':o/r'`. That path is still
    /// not `o/r`, and `:o` is not an owner any host can have, so answering
    /// `o/r`, or `:o/r`, for it would be wrong either way.
    #[test]
    fn parse_github_remote_refuses_gits_explicit_remote_helper_syntax() {
        for url in [
            "github.com::o/r",
            "git@github.com::o/r",
            "github.com::",
            "github.com::o/r.git",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
        // The ordinary scp-like forms are untouched, including the verbatim
        // encoded one: git hands an scp-like path to ssh without decoding it.
        let github = |owner_repo: &str| {
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
            })
        };
        assert_eq!(parse_github_remote("github.com:o/r"), github("o/r"));
        assert_eq!(parse_github_remote("git@github.com:o/r.git"), github("o/r"));
        assert_eq!(parse_github_remote("github.com:o%2Fr/x"), github("o%2Fr/x"),);
    }

    /// The remote-helper rule tests the byte after the FIRST colon, and not a
    /// blunt "contains `::`", because a scheme-qualified IPv6 literal contains
    /// `::` and is not a helper invocation. Such an address never reaches the
    /// scp-like branch at all (the `//` after the scheme ends it first), and
    /// this pins that it still does not.
    ///
    /// MEASURED: `git ls-remote ssh://[::1]/o/r` reaches ssh as
    /// `::1 git-upload-pack '/o/r'`, an ordinary ssh remote. dux refuses it
    /// because `::1` is not a GitHub host, which is the only reason it should.
    #[test]
    fn parse_github_remote_leaves_a_scheme_qualified_ipv6_address_to_the_host_check() {
        assert_eq!(split_scp_like("ssh://[::1]/o/r"), None);
        assert_eq!(split_scp_like("ssh://[::1]:2222/o/r"), None);
        assert_eq!(parse_github_remote("ssh://[::1]/o/r"), None);
        assert_eq!(parse_github_remote("ssh://[::1]:2222/o/r"), None);
    }

    /// The full behaviour table, pinned as one test so no future rewrite of the
    /// parser can quietly move any single row of it.
    #[test]
    fn parse_github_remote_behaviour_table() {
        let github = |owner_repo: &str| {
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
            })
        };
        let cases: [(&str, Option<GitHubRemote>); 46] = [
            // Whitespace INSIDE the address. The literal check refuses only
            // whitespace at the edges, because a git remote really can hold it
            // there and refusing it is the point; an interior space is a
            // different thing, and it is part of the host or of the path. What
            // git would contact for the first of these is a host whose name
            // begins with a space, so none of them names a repository on
            // github.com, and the policy must not launder the space away.
            ("git@ github.com:o/r.git", None),
            ("ssh://git@ github.com/o/r", None),
            ("github.com :o/r", None),
            ("git@github.com: o/r", None),
            // GitHub's documented port-443 SSH endpoint is github.com reached
            // another way, so it parses, and it comes back NORMALISED because
            // the host is handed to `gh` as an API host.
            ("ssh://git@ssh.github.com:443/o/r.git", github("o/r")),
            ("ssh://git@ssh.github.com/o/r.git", github("o/r")),
            ("git@ssh.github.com:o/r.git", github("o/r")),
            // It is documented for ssh and nothing else, it has no enterprise
            // equivalent, and the match is the exact hostname.
            ("https://ssh.github.com/o/r", None),
            ("ssh://git@ssh.github.example.com/o/r", None),
            ("ssh://git@sshgithub.com/o/r", None),
            ("ssh://git@evil-ssh.github.com.attacker.example/o/r", None),
            // The colon precedes the first slash, so git reads this as the
            // scp-like form and contacts the host `user`.
            ("user:token@github.com/o/r", None),
            // Git matches a scheme case sensitively and reads
            // `<transport>::<address>` as an explicit remote helper, so neither
            // of these names a GitHub repository git could reach.
            ("SSH://git@GitHub.com/o/r", None),
            ("HTTPS://github.com/o/r", None),
            ("github.com::o/r", None),
            ("git@github.com::o/r", None),
            // The authority decides where git cuts for the ssh-style
            // transports, so both of these name something other than a
            // repository on github.com.
            ("ssh://user%2F@github.com/o/r.git", None),
            ("git://user%2F@github.com/o/r", None),
            ("git://user@github.com/o/r.git", None),
            // The web transports split before they decode, so the same escape
            // moves nothing and these are ordinary GitHub remotes. Measured:
            // both reach `https://nonexistent-host.invalid/o/r/` when the
            // authority is spelled against a host that does not resolve.
            ("https://user:p%40ss@github.com/o/r.git", github("o/r")),
            ("https://user%2Fx@github.com/o/r.git", github("o/r")),
            // No scheme and no colon before the first slash is not an address:
            // git reads it as a relative local path, so none of these name a
            // repository on github.com.
            ("github.com/o/r", None),
            ("github.com/o/r/x", None),
            ("GitHub.com/o/r", None),
            (r"C:\repo", None),
            ("ssh://github.com/o/r/extra", None),
            ("github.com:o/r/extra", None),
            ("git@github.com:o/r/extra", None),
            ("ssh://github.com/o/r.git/", github("o/r")),
            ("ssh://github.com/o/r%2Egit", github("o/r")),
            ("user@github.com/o/r", None),
            ("user:tok@github.com/o/r", None),
            ("github.com:o/r", github("o/r")),
            ("git@GitHub.com:o/r.git", github("o/r")),
            ("ssh://GITHUB.COM/o/r", github("o/r")),
            ("ssh://github.com:99999/o/r", None),
            ("ssh://github.com:abc/o/r", None),
            ("git@github.com:o/r.git", github("o/r")),
            ("https://github.com/o/r.git", github("o/r")),
            ("ssh://git@github.com/o/r.git", github("o/r")),
            ("git@gitlab.com:o/r.git", None),
            ("ssh://git@gitlab.com/o/r.git", None),
            ("https://gitlab.com/o/r.git", None),
            ("/some/path/repo.git", None),
            ("file:///some/path/repo.git", None),
            // A remote is not a browser URL: the whole path is the repository
            // path, so this is not `o/r`.
            ("https://github.com/o/r/tree/main", None),
        ];
        for (url, expected) in cases {
            assert_eq!(parse_github_remote(url), expected, "{url}");
        }
    }

    #[test]
    fn parse_github_enterprise_https_url_preserves_host() {
        assert_eq!(
            parse_github_remote("https://github.example.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.example.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_enterprise_ssh_url_preserves_host() {
        assert_eq!(
            parse_github_remote("git@github.example.com:octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.example.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_ssh_scheme_url_with_user_and_git_suffix() {
        assert_eq!(
            parse_github_remote("ssh://git@github.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_ssh_scheme_url_without_git_suffix() {
        assert_eq!(
            parse_github_remote("ssh://git@github.com/octocat/Hello-World"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_ssh_scheme_url_without_user() {
        assert_eq!(
            parse_github_remote("ssh://github.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_ssh_scheme_url_drops_the_ssh_port() {
        // The port belongs to the ssh service, not to the host's API, and the
        // parsed host is handed to `gh`, so it must come back bare.
        assert_eq!(
            parse_github_remote("ssh://git@github.com:2222/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_ssh_scheme_enterprise_host_is_preserved() {
        assert_eq!(
            parse_github_remote("ssh://git@github.example.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.example.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    /// GitHub documents a second SSH endpoint, `ssh.github.com` on port 443,
    /// for people on networks that block port 22. A remote pointed at it is an
    /// ordinary GitHub remote and must produce a pull-request banner like any
    /// other, so both spellings of it parse.
    ///
    /// The host comes back as `github.com` rather than as written. MEASURED,
    /// git 2.55.0, isolated `HOME`, `GIT_CONFIG_NOSYSTEM=1` and a stub
    /// `GIT_SSH_COMMAND` printing its argv, so nothing left the machine:
    ///
    /// ```text
    /// ssh://git@ssh.github.com:443/o/r.git
    ///   -> -o SendEnv=GIT_PROTOCOL -p 443 git@ssh.github.com git-upload-pack '/o/r.git'
    /// ssh://git@ssh.github.com/o/r.git
    ///   -> git@ssh.github.com git-upload-pack '/o/r.git'
    /// git@ssh.github.com:o/r.git
    ///   -> git@ssh.github.com git-upload-pack 'o/r.git'
    /// ```
    ///
    /// The port is dropped as it is for every ssh remote: it is the ssh
    /// service's port and says nothing about the host's API.
    #[test]
    fn parse_github_documented_ssh_alt_host_normalises_to_github_com() {
        for url in [
            "ssh://git@ssh.github.com:443/o/r.git",
            "ssh://git@ssh.github.com/o/r.git",
            "ssh://ssh.github.com/o/r.git",
            "git@ssh.github.com:o/r.git",
            "ssh.github.com:o/r",
            "git+ssh://git@ssh.github.com/o/r.git",
            "ssh+git://git@ssh.github.com/o/r.git",
            "ssh://git@SSH.GitHub.com/o/r.git",
        ] {
            assert_eq!(
                parse_github_remote(url),
                Some(GitHubRemote {
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                }),
                "{url}",
            );
        }
    }

    /// The alt host is accepted for the transport GitHub documents it for and
    /// for nothing else, and it is an EXACT hostname match rather than a prefix,
    /// suffix or substring test.
    ///
    /// `https://ssh.github.com/...` is not a documented endpoint, so dux does
    /// not invent one. Neither is an enterprise `ssh.` variant: GitHub
    /// Enterprise Server publishes no equivalent, so guessing at one would be
    /// making up an address on a customer's own network. And the native git
    /// protocol on that name is not documented either.
    #[test]
    fn parse_github_refuses_undocumented_ssh_alt_host_spellings() {
        for url in [
            // Not a documented endpoint for the web transports.
            "https://ssh.github.com/o/r",
            "https://ssh.github.com/o/r.git",
            "http://ssh.github.com/o/r",
            "git://ssh.github.com/o/r",
            // No documented GitHub Enterprise Server equivalent exists.
            "ssh://git@ssh.github.example.com/o/r",
            "git@ssh.github.example.com:o/r.git",
            // Exact match, not a substring or suffix test.
            "ssh://git@sshgithub.com/o/r",
            "ssh://git@evil-ssh.github.com.attacker.example/o/r",
            "ssh://git@ssh.github.com.attacker.example/o/r",
            "ssh://git@x.ssh.github.com/o/r",
            "git@sshgithub.com:o/r.git",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// `user:token@host/o/r` is not the bare `host/path` form: the colon
    /// precedes the first slash, so git reads the WHOLE value as the scp-like
    /// spelling and the host it contacts is `user`. MEASURED, git 2.55.0, same
    /// isolated setup and stub ssh as above:
    ///
    /// ```text
    /// $ git remote add origin user:token@nonexistent-host.invalid/o/r
    /// $ git ls-remote origin
    /// STUB-SSH-ARGV: user git-upload-pack 'token@nonexistent-host.invalid/o/r'
    /// ```
    ///
    /// (Drop the colon and it really is a local path: `user@nonexistent-host
    /// .invalid/o/r` fails with "does not appear to be a git repository" and the
    /// stub ssh is never called.)
    ///
    /// It lives here rather than in the bare-form test because it is refused for
    /// a different reason: not "git reads this as a folder", but "the host git
    /// would contact is `user`, which is not GitHub".
    #[test]
    fn parse_github_remote_refuses_credentials_before_a_scp_like_colon() {
        assert_eq!(
            parse_github_remote("user:token@github.com/octocat/Hello-World"),
            None,
        );
        assert_eq!(parse_github_remote("user:token@github.com/o/r"), None);
    }

    #[test]
    fn parse_github_ssh_scheme_rejects_non_github_host() {
        // The parsed host is queried with `gh`, so a non-GitHub host must not
        // be accepted through the ssh:// spelling either.
        assert_eq!(
            parse_github_remote("ssh://git@gitlab.com/owner/repo.git"),
            None,
        );
        assert_eq!(
            parse_github_remote("ssh://git@gitlab.com:2222/owner/repo.git"),
            None,
        );
    }

    #[test]
    fn parse_github_https_url_does_not_leak_embedded_credentials() {
        assert_eq!(
            parse_github_remote("https://user:token@github.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_ssh_scheme_url_does_not_leak_embedded_credentials() {
        assert_eq!(
            parse_github_remote("ssh://user:token@github.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    #[test]
    fn parse_github_url_rejects_file_and_local_paths() {
        assert_eq!(parse_github_remote("file:///some/path/repo.git"), None);
        assert_eq!(parse_github_remote("/some/path/repo.git"), None);
        assert_eq!(parse_github_remote("../sibling/repo"), None);
    }

    /// `github.com/owner/repo`, with no scheme and no colon, is not a network
    /// address at all. Git's grammar offers exactly two remote spellings that
    /// leave the machine: a scheme-qualified URL, and the scp-like
    /// `[user@]host:path`, which REQUIRES the colon to come before any slash.
    /// A value with neither is a RELATIVE LOCAL PATH, and git reads it as one.
    ///
    /// MEASURED, git 2.55.0, isolated `HOME`, `GIT_CONFIG_NOSYSTEM=1`, a stub
    /// `GIT_SSH_COMMAND` that prints its argv, and a `.invalid` host so nothing
    /// can leave the machine:
    ///
    /// ```text
    /// $ git remote add bare nonexistent-host.invalid/o/r
    /// $ GIT_TRACE=1 git ls-remote bare
    /// trace: run_command: git-upload-pack 'nonexistent-host.invalid/o/r'
    /// trace: built-in: git upload-pack nonexistent-host.invalid/o/r
    /// fatal: 'nonexistent-host.invalid/o/r' does not appear to be a git repository
    /// $ mkdir -p nonexistent-host.invalid/o && git init --bare nonexistent-host.invalid/o/r
    /// $ git ls-remote bare; echo $?
    /// 0
    /// ```
    ///
    /// The stub ssh is never called, no name is ever resolved, and once the
    /// DIRECTORY exists git reads it happily as a local repository. Contrast
    /// the scp-like spelling of the same words, which does go over the network:
    ///
    /// ```text
    /// $ git remote add scp nonexistent-host.invalid:o/r
    /// $ git ls-remote scp
    /// STUB_SSH_ARGV: nonexistent-host.invalid git-upload-pack 'o/r'
    /// ```
    ///
    /// So a remote written the bare way points at a folder on disk. dux used to
    /// answer host `github.com`, repository `o/r` for it and go and ask GitHub
    /// about a directory. It is refused instead, whatever the case of the host
    /// and with or without a `user@` in front (which is not git syntax in any
    /// spelling either: with no scheme there is no authority for credentials to
    /// belong to).
    #[test]
    fn parse_github_remote_refuses_a_bare_host_and_path() {
        for url in [
            "github.com/octocat/Hello-World",
            "github.com/octocat/Hello-World.git",
            "GitHub.com/octocat/Hello-World",
            "github.com/o/r",
            "github.com/o/r/x",
            "user@github.com/octocat/Hello-World",
            "gitlab.com/o/r",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
    }

    /// The scp-like spelling's user part is optional: git treats `host:path` as
    /// ssh whenever the colon precedes any slash, with or without `user@`.
    #[test]
    fn parse_github_scp_like_without_user() {
        assert_eq!(
            parse_github_remote("github.com:octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    /// The path of an ssh remote IS the repository, so a third segment names a
    /// different repository than `owner/repo`. Answering `owner/repo` sent `gh`
    /// somewhere git never goes.
    #[test]
    fn parse_github_ssh_forms_reject_extra_path_segments() {
        assert_eq!(
            parse_github_remote("ssh://github.com/octocat/Hello-World/extra"),
            None
        );
        assert_eq!(
            parse_github_remote("github.com:octocat/Hello-World/extra"),
            None
        );
        assert_eq!(
            parse_github_remote("git@github.com:octocat/Hello-World/extra"),
            None,
        );
    }

    /// A trailing slash is not part of the repository name, and it has to come
    /// off before the `.git` suffix or the suffix no longer matches. Exactly ONE
    /// comes off, though: `Hello-World//` is refused, because the second slash
    /// leaves an empty component and an empty component is not a repository.
    /// That is the same rule that stops a
    /// decoded `%2F` at the boundary from impersonating the syntactic slash; see
    /// `parse_github_remote_refuses_decoded_separators_at_the_path_boundaries`.
    #[test]
    fn parse_github_remote_trims_one_trailing_slash() {
        for url in [
            "ssh://github.com/octocat/Hello-World.git/",
            "https://github.com/octocat/Hello-World.git/",
            "github.com:octocat/Hello-World.git/",
        ] {
            assert_eq!(
                parse_github_remote(url),
                Some(GitHubRemote {
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                }),
                "{url}",
            );
        }
    }

    /// git percent-decodes the path of a real URL, so dux must too: the remote
    /// below addresses `/octocat/Hello-World.git`. A decoded DOT is legitimate
    /// inside a repository name and keeps working; a decoded SLASH never is,
    /// and is refused wherever it appears.
    #[test]
    fn parse_github_url_decodes_percent_escapes() {
        assert_eq!(
            parse_github_remote("ssh://github.com/octocat/Hello-World%2Egit"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
        // A decoded separator is refused rather than counted. This one was
        // already refused, by the segment count.
        assert_eq!(
            parse_github_remote("ssh://github.com/octocat/Hello-World%2Fextra"),
            None,
        );
        // And this one was pinned the other way round, as `octocat/Hello-World`,
        // which encoded the wrong assumption: that a decoded slash in the
        // MIDDLE of a path is a separator dux may act on. It is not. The real
        // service was asked, and `git ls-remote` for this address answers "Not
        // Found" while `octocat/Hello-World` exists, so the accepted answer
        // named a repository this remote does not address. Neither a GitHub
        // owner nor a repository name can contain a slash, so a decoded one
        // always means the address names something other than what it appears
        // to name, in every scheme and at every position.
        assert_eq!(
            parse_github_remote("https://github.com/octocat%2FHello-World"),
            None,
        );
        assert_eq!(
            parse_github_remote("https://github.com/octocat%2FHello-World.git"),
            None,
        );
        assert_eq!(
            parse_github_remote("ssh://github.com/octocat%2FHello-World.git"),
            None,
        );
    }

    /// Hostnames are case-insensitive, and the parsed host is handed to `gh`,
    /// so it is compared and stored lowercased; a capitalised host must not fall
    /// into the silent no-pull-request-anywhere failure of the ssh one.
    ///
    /// The SCHEME stays case sensitive, because git's is (measured in
    /// `parse_github_remote_refuses_a_scheme_spelled_in_the_wrong_case`), so an
    /// uppercase-scheme row is a refusal in that test, not an accepted row here.
    #[test]
    fn parse_github_host_is_matched_and_stored_case_insensitively() {
        for url in [
            "git@GitHub.com:octocat/Hello-World.git",
            "GitHub.com:octocat/Hello-World.git",
            "ssh://GITHUB.COM/octocat/Hello-World.git",
            "ssh://git@GitHub.com/octocat/Hello-World.git",
            "https://GitHub.COM/octocat/Hello-World.git",
        ] {
            assert_eq!(
                parse_github_remote(url),
                Some(GitHubRemote {
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                }),
                "{url}",
            );
        }
        // The bare `GitHub.com/octocat/Hello-World` spelling was the sixth row
        // here and is now a refusal, for a reason that has nothing to do with
        // case: git reads a value with no scheme and no colon before the first
        // slash as a relative LOCAL PATH, so accepting it meant asking GitHub
        // about a directory on disk. See
        // `parse_github_remote_refuses_a_bare_host_and_path`.
        assert_eq!(parse_github_remote("GitHub.com/octocat/Hello-World"), None);
    }

    /// `github.com:octocat/…` parses "successfully" as a URL whose scheme is
    /// `github.com`, so the scp-like branch has to be tried first, and the
    /// scheme allow-list has to be closed as well.
    #[test]
    fn parse_github_url_accepts_only_git_transport_schemes() {
        assert_eq!(
            parse_github_remote("git://github.com/octocat/Hello-World.git"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
        assert_eq!(
            parse_github_remote("ftp://github.com/octocat/Hello-World"),
            None
        );
        // `git+ssh://` is a valid git scheme that invokes SSH, so it is
        // accepted; see `parse_github_remote_accepts_the_ssh_scheme_aliases`.
        assert_eq!(
            parse_github_remote("git+ssh://github.com/octocat/Hello-World"),
            Some(GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
            }),
        );
    }

    /// Pins what the URL parser actually does with the shapes at the edges,
    /// rather than assuming. An out-of-range or non-numeric port is a parse
    /// error, not a host we could mistakenly keep; a scheme with no host has no
    /// host to qualify.
    #[test]
    fn parse_github_url_rejects_malformed_authorities() {
        assert_eq!(
            parse_github_remote("ssh://github.com:99999/octocat/Hello-World"),
            None
        );
        assert_eq!(
            parse_github_remote("ssh://github.com:abc/octocat/Hello-World"),
            None
        );
        assert_eq!(parse_github_remote("ssh:///octocat/Hello-World"), None);
        // An internationalised host is normalised by the `url` crate (punycode
        // under http(s), percent-encoding under ssh) and neither result is a
        // GitHub host, so both are rejected. dux adds no normalisation of its
        // own.
        assert_eq!(
            parse_github_remote("https://gïthub.com/octocat/Hello-World"),
            None
        );
        assert_eq!(
            parse_github_remote("ssh://gïthub.com/octocat/Hello-World"),
            None
        );
    }

    /// GitHub does not allow a repository named `.git`, and a bare `.git`
    /// segment is the suffix rather than a name, so there is no repository left
    /// to ask about.
    #[test]
    fn parse_github_url_rejects_a_repository_named_dot_git() {
        assert_eq!(parse_github_remote("ssh://github.com/octocat/.git"), None);
        assert_eq!(parse_github_remote("https://github.com/octocat/.git"), None);
    }

    // ── unborn-HEAD / initial-commit tests ───────────────────────

    /// Create a temporary repo with `git init` but NO commit (unborn HEAD),
    /// with a local identity configured so a commit can be made if asked.
    fn init_test_repo_no_commit() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let run = |args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(p)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "test"]);
        run(&["config", "user.email", "t@t"]);
        dir
    }

    #[test]
    fn repo_has_commits_is_false_on_unborn_head() {
        let repo = init_test_repo_no_commit();
        assert!(
            !repo_has_commits(repo.path()),
            "a fresh `git init` with no commits must report no commits"
        );
    }

    #[test]
    fn repo_has_commits_is_true_after_a_commit() {
        let repo = init_test_repo(); // makes one empty commit
        assert!(
            repo_has_commits(repo.path()),
            "a repo with a commit must report having commits"
        );
    }

    #[test]
    fn repo_has_commits_is_false_for_non_repo() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!repo_has_commits(tmp.path()));
    }

    #[test]
    fn create_initial_commit_makes_head_resolvable() {
        let repo = init_test_repo_no_commit();
        assert!(!repo_has_commits(repo.path()));
        create_initial_commit(repo.path()).expect("initial commit should succeed");
        assert!(
            repo_has_commits(repo.path()),
            "after create_initial_commit, HEAD must resolve to a commit"
        );
    }

    #[test]
    fn create_initial_commit_does_not_stage_existing_files() {
        // A folder can contain files before `git init`. The empty initial
        // commit must NOT commit them: they stay untracked afterwards.
        let repo = init_test_repo_no_commit();
        std::fs::write(repo.path().join("wip.txt"), "work in progress").unwrap();
        create_initial_commit(repo.path()).expect("initial commit should succeed");

        let out = test_support::git_command()
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "status",
                "--porcelain",
            ])
            .output()
            .unwrap();
        let status = String::from_utf8_lossy(&out.stdout);
        assert!(
            status.contains("?? wip.txt"),
            "existing file must remain untracked after the empty initial commit, got: {status:?}"
        );
    }

    #[test]
    fn create_initial_commit_is_idempotent_when_already_born() {
        // Called on a repo that already has a commit (e.g. one raced in), it must
        // NOT add a second commit; it returns Ok with the current branch so the
        // caller can still register the project.
        let repo = init_test_repo(); // one empty commit on "main"
        assert!(repo_has_commits(repo.path()));
        let count_before = test_support::git_command()
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "rev-list",
                "--count",
                "HEAD",
            ])
            .output()
            .unwrap();
        let before = String::from_utf8_lossy(&count_before.stdout)
            .trim()
            .to_string();

        let branch =
            create_initial_commit(repo.path()).expect("already-born repo is idempotent success");
        assert_eq!(branch, "main", "returns the current branch");

        let count_after = test_support::git_command()
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "rev-list",
                "--count",
                "HEAD",
            ])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&count_after.stdout).trim(),
            before,
            "must not add a second commit to a born repo"
        );
    }

    #[test]
    fn create_initial_commit_produces_a_truly_empty_commit() {
        // The commit must contain no files, regardless of an untracked working
        // tree: its tree must equal the empty tree.
        let repo = init_test_repo_no_commit();
        std::fs::write(repo.path().join("untracked.txt"), "x").unwrap();
        create_initial_commit(repo.path()).expect("initial commit should succeed");

        // `git show --stat` on a truly empty commit lists no files.
        let out = test_support::git_command()
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "show",
                "--stat",
                "--format=",
                "HEAD",
            ])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout);
        assert!(
            stat.trim().is_empty(),
            "the initial commit must have an empty tree (no files), got: {stat:?}"
        );
    }

    #[test]
    fn create_initial_commit_refuses_when_files_are_staged() {
        // If the user staged files before adding the repo, we must NOT silently
        // bake them into the "empty" initial commit. Refuse instead.
        let repo = init_test_repo_no_commit();
        std::fs::write(repo.path().join("secret.env"), "TOKEN=abc").unwrap();
        let add = test_support::git_command()
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "add",
                "secret.env",
            ])
            .output()
            .unwrap();
        assert!(add.status.success());

        let result = create_initial_commit(repo.path());
        assert!(
            result.is_err(),
            "create_initial_commit must refuse when the index has staged content"
        );
        assert!(
            !repo_has_commits(repo.path()),
            "refusing must leave the repo commit-less (nothing was committed)"
        );
    }

    #[test]
    fn create_initial_commit_surfaces_the_git_error_when_it_fails() {
        // Exercise the failure path deterministically: a read-only object store
        // lets the read-only pre-checks pass (unborn HEAD, clean index) but makes
        // writing the commit objects fail. The error must be surfaced (carrying
        // git's stderr) and the repo must stay commit-less.
        if is_root() {
            // root bypasses DAC write bits, so the read-only trick can't fail git.
            return;
        }
        let repo = init_test_repo_no_commit();
        let objects = repo.path().join(".git/objects");
        let mut perms = std::fs::metadata(&objects).unwrap().permissions();
        let original = perms.clone();
        perms.set_readonly(true);
        std::fs::set_permissions(&objects, perms).unwrap();

        let result = create_initial_commit(repo.path());

        // Restore write permission so the TempDir can be cleaned up.
        std::fs::set_permissions(&objects, original).unwrap();

        let err = result.expect_err("commit into a read-only object store must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains(&repo.path().display().to_string()),
            "error must name the repo path, got: {msg}"
        );
        assert!(
            !repo_has_commits(repo.path()),
            "a failed commit must leave the repo commit-less"
        );
    }

    /// True when the test process runs as uid 0 (root ignores DAC write bits, so
    /// permission-based failure injection is a no-op).
    fn is_root() -> bool {
        Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
    }

    #[test]
    fn create_initial_commit_runs_no_hooks() {
        // The bootstrap commit is built with plumbing, so NO hook runs, not
        // pre-commit/commit-msg (which `--no-verify` would skip) and crucially not
        // post-commit/reference-transaction (which `--no-verify` does NOT skip).
        let repo = init_test_repo_no_commit();
        let hooks = repo.path().join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for name in ["pre-commit", "post-commit", "reference-transaction"] {
            let hook = hooks.join(name);
            std::fs::write(&hook, format!("#!/bin/sh\ntouch RAN_{name}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        create_initial_commit(repo.path()).expect("commit should succeed with hooks present");
        assert!(repo_has_commits(repo.path()));
        for name in ["pre-commit", "post-commit", "reference-transaction"] {
            assert!(
                !repo.path().join(format!("RAN_{name}")).exists(),
                "the {name} hook must not have executed"
            );
        }
    }

    #[test]
    fn create_initial_commit_works_on_a_bare_repo() {
        // A fresh `git init --bare` repo has no work tree, so `git commit` can't
        // be used: the plumbing path must still bootstrap it.
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init", "--bare", "-b", "main"]);
        run(&["config", "user.name", "test"]);
        run(&["config", "user.email", "t@t"]);
        assert_eq!(repo_commit_state(dir.path()), CommitState::Unborn);

        create_initial_commit(dir.path()).expect("bare repo bootstrap should succeed");
        assert!(
            repo_has_commits(dir.path()),
            "the bare repo must have a commit after bootstrap"
        );
    }

    #[test]
    fn create_initial_commit_is_idempotent_on_a_born_detached_head() {
        // Born + detached HEAD (no symbolic ref): still idempotent success (no
        // second commit, no error), and the branch it returns is empty when its
        // HEAD is detached.
        let repo = init_test_repo(); // one commit on "main"
        let run = |args: &[&str]| {
            assert!(
                test_support::git_command()
                    .args(args)
                    .current_dir(repo.path())
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        run(&["checkout", "--detach"]);
        assert_eq!(repo_commit_state(repo.path()), CommitState::Born);

        let branch = create_initial_commit(repo.path())
            .expect("a born detached-HEAD repo must be idempotent success, not an error");
        // Detached HEAD has no symbolic branch name: the returned branch is
        // empty (the worker degrades this to the "main" fallback, tested in
        // project_browser).
        assert!(
            branch.is_empty(),
            "the branch is empty when HEAD is detached, got {branch:?}"
        );
        let out = test_support::git_command()
            .args([
                "-C",
                repo.path().to_string_lossy().as_ref(),
                "rev-list",
                "--count",
                "HEAD",
            ])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "1",
            "must not add a second commit"
        );
    }

    #[test]
    fn create_initial_commit_is_race_safe_across_threads() {
        // Two threads bootstrap the SAME unborn repo concurrently (simulating two
        // dux instances). The update-ref CAS must let exactly one commit land
        // (never two), and the loser must NOT hard-error: it sees the repo is now
        // Born and returns Ok too. End state: exactly one commit.
        let repo = init_test_repo_no_commit();
        let path = repo.path().to_path_buf();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let p = path.clone();
                let b = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    create_initial_commit(&p)
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        assert!(
            results.iter().all(std::result::Result::is_ok),
            "neither racer should hard-error, got: {results:?}"
        );
        // Exactly one commit exists (the CAS prevented a second).
        let out = test_support::git_command()
            .args([
                "-C",
                path.to_string_lossy().as_ref(),
                "rev-list",
                "--count",
                "HEAD",
            ])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "1",
            "the race must leave exactly one commit"
        );
    }

    /// Body of the identity-starved bootstrap, run by the parent tests below in a
    /// CHILD process because per-command isolation cannot reach the git
    /// commands production spawns; only the process environment can.
    #[test]
    #[ignore = "helper process for the create_initial_commit identity tests"]
    fn create_initial_commit_identity_free_child() {
        let Ok(path) = std::env::var("DUX_TEST_UNBORN_REPO") else {
            return;
        };
        create_initial_commit(Path::new(&path))
            .expect("the bootstrap commit must not need a resolvable git identity");
    }

    /// An unborn repo git cannot work out an identity for, on ANY host: the
    /// environment carries none, the config files are unreachable, and
    /// `user.useConfigOnly` stops git synthesizing one from the hostname (which a
    /// dotted host with a GECOS name would otherwise let it do, leaving the test
    /// asserting nothing).
    fn identity_starved_repo(config: &[(&str, &str)]) -> tempfile::TempDir {
        let repo = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.useConfigOnly", "true"]);
        for (key, value) in config {
            run(&["config", key, value]);
        }
        repo
    }

    /// Bootstrap `repo` in a child process whose environment can tell git
    /// nothing, and hand back the author line the commit landed with.
    fn bootstrap_without_identity(repo: &Path) -> String {
        let home = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "git::tests::create_initial_commit_identity_free_child",
                "--ignored",
                "--nocapture",
            ])
            .env("DUX_TEST_UNBORN_REPO", repo)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env_remove("GIT_AUTHOR_NAME")
            .env_remove("GIT_AUTHOR_EMAIL")
            .env_remove("GIT_COMMITTER_NAME")
            .env_remove("GIT_COMMITTER_EMAIL")
            .env_remove("EMAIL")
            .env_remove("EMAIL_ADDRESS");
        test_support::isolate_git_config(&mut child);
        let out = child.output().expect("re-run the test binary");
        assert!(
            out.status.success(),
            "the identity-starved child must bootstrap the repo:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let author = test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "log",
                "-1",
                "--format=%an <%ae>",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&author.stdout).trim().to_string()
    }

    #[test]
    fn create_initial_commit_succeeds_with_no_git_identity() {
        // A clean CI runner: nothing configured anywhere. dux's own empty commit
        // signs itself rather than failing the whole project add.
        let repo = identity_starved_repo(&[]);
        assert_eq!(
            bootstrap_without_identity(repo.path()),
            "dux <dux@localhost>",
            "the fallback identity is what signed the bootstrap commit"
        );
    }

    #[test]
    fn create_initial_commit_keeps_a_configured_name_when_only_the_email_is_missing() {
        // Only what git is missing is supplied: a repo that knows a name keeps
        // it, and the fallback fills in the address alone.
        let repo = identity_starved_repo(&[("user.name", "Real Person")]);
        assert_eq!(
            bootstrap_without_identity(repo.path()),
            "Real Person <dux@localhost>",
            "a configured name must survive the fallback"
        );
    }

    #[test]
    fn create_initial_commit_keeps_a_configured_identity() {
        // The fallback is a last resort: wherever git can resolve a real
        // identity, that identity is the one on dux's bootstrap commit.
        let repo = init_test_repo_no_commit();
        let run = |args: &[&str]| {
            test_support::git_command()
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap()
        };
        assert!(
            run(&["config", "user.name", "Real Person"])
                .status
                .success(),
            "set user.name"
        );
        assert!(
            run(&["config", "user.email", "real@example.com"])
                .status
                .success(),
            "set user.email"
        );

        create_initial_commit(repo.path()).expect("initial commit should succeed");

        let author = run(&["log", "-1", "--format=%an <%ae>"]);
        assert_eq!(
            String::from_utf8_lossy(&author.stdout).trim(),
            "Real Person <real@example.com>",
            "a configured identity must win over the fallback"
        );
    }

    #[test]
    fn repo_commit_state_distinguishes_born_unborn_and_non_repo() {
        assert_eq!(
            repo_commit_state(init_test_repo_no_commit().path()),
            CommitState::Unborn
        );
        assert_eq!(
            repo_commit_state(init_test_repo().path()),
            CommitState::Born
        );
        // A non-repo path can't be classified: Indeterminate, never Unborn.
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(repo_commit_state(tmp.path()), CommitState::Indeterminate);
    }

    /// The plan's worst hazard: git answers questions by walking UP parent
    /// directories, so a folder inside somebody else's repository would happily
    /// report, stage and commit to the parent. Only the repository's own top
    /// level counts as a working repository.
    #[test]
    fn a_folder_is_a_working_repo_only_when_it_is_the_repositorys_top_level() {
        let repo = init_test_repo();
        assert_eq!(
            folder_repo_status(repo.path()),
            FolderRepoStatus::WorkingRepo
        );

        let sub = repo.path().join("src");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(
            folder_repo_status(&sub),
            FolderRepoStatus::InsideRepoRootedElsewhere,
            "a folder inside a repository must never drive the parent's changes panel"
        );

        let plain = tempfile::tempdir().unwrap();
        assert_eq!(folder_repo_status(plain.path()), FolderRepoStatus::NoRepo);

        let bare = tempfile::tempdir().unwrap();
        let out = test_support::git_command()
            .args(["init", "--bare"])
            .current_dir(bare.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            folder_repo_status(bare.path()),
            FolderRepoStatus::NoRepo,
            "a bare repository has no work tree, so there is nothing for a changes panel to show"
        );

        let git_dir = repo.path().join(".git");
        assert_eq!(
            folder_repo_status(&git_dir),
            FolderRepoStatus::NoRepo,
            "git's own internals are the quiet case, not a working repository"
        );
    }

    /// The NUL form is what keeps a path from forging a record boundary, which
    /// is the whole reason the targeted removal can trust the list it reads.
    #[test]
    fn worktree_registrations_survive_a_newline_in_a_path() {
        let raw = b"worktree /repo\0HEAD abc\0branch refs/heads/main\0\0\
                    worktree /wt/wei rd\nname\0HEAD abc\0branch refs/heads/W\0prunable gitdir file points to non-existent location\0\0";
        let parsed = parse_worktree_registrations(raw);
        assert_eq!(parsed.len(), 2, "{parsed:?}");
        assert_eq!(parsed[0].path, Path::new("/repo"));
        assert!(!parsed[0].prunable);
        assert_eq!(parsed[1].path, Path::new("/wt/wei rd\nname"));
        assert!(parsed[1].prunable);
    }

    /// A registration whose directory is still there is somebody's working copy:
    /// `git worktree remove --force` would DELETE it, measured, so the prunable
    /// verdict gates the call rather than merely informing it.
    #[test]
    fn a_live_registration_is_refused_rather_than_removed() {
        let repo = init_test_repo();
        let live = repo.path().join("wt-live");
        add_worktree_new_branch_at(repo.path(), &live, "live", Some("HEAD")).unwrap();

        let err = forget_missing_worktree_registration(repo.path(), &live)
            .expect_err("a live registration is refused");
        assert!(
            format!("{err:#}").contains("still has a working copy"),
            "{err:#}"
        );
        assert!(live.exists(), "and the directory is untouched");
    }

    /// Unregistering a worktree whose folder comes back, holding only files git ignores, after
    /// dux first found nothing there and before git's entry goes is refused: the folder, its
    /// files and git's entry for it stay, and every other worktree stays registered.
    #[test]
    fn unregistering_a_gone_worktree_refuses_a_folder_that_came_back() {
        let repo = init_test_repo();
        let common = repo.path().join(".git");
        std::fs::create_dir_all(common.join("info")).unwrap();
        std::fs::write(common.join("info/exclude"), "build.log\n").unwrap();
        let gone = repo.path().join("wt-gone");
        let other = repo.path().join("wt-other");
        add_worktree_new_branch_at(repo.path(), &gone, "gone", Some("HEAD")).unwrap();
        add_worktree_new_branch_at(repo.path(), &other, "other", Some("HEAD")).unwrap();
        let gone = gone.canonicalize().unwrap();
        let moved = repo.path().join("moved-away");
        std::fs::rename(&gone, &moved).unwrap();
        let (back, to) = (moved.clone(), gone.clone());
        unregister_hooks::before_removal_at(
            &gone,
            Box::new(move || {
                std::fs::rename(&back, &to).unwrap();
                std::fs::write(to.join("build.log"), "kept").unwrap();
            }),
        );

        let refused = unregister_gone_worktree(repo.path(), &gone)
            .expect_err("a folder back at the path is refused");

        assert!(format!("{refused:#}").contains("again"), "{refused:#}");
        assert_eq!(
            std::fs::read_to_string(gone.join("build.log")).unwrap(),
            "kept"
        );
        let listed: Vec<PathBuf> = list_worktrees(repo.path())
            .unwrap()
            .into_iter()
            .map(|worktree| worktree.path)
            .collect();
        assert!(listed.contains(&gone), "git's entry stays: {listed:?}");
        assert!(
            listed.contains(&other.canonicalize().unwrap()),
            "{listed:?}"
        );
    }

    /// Of git's entries naming the folder of a gone worktree, every one git holds locked
    /// stays: the only entry, locked, is refused, and once another that is not locked names the
    /// folder too, that one is the one unregistered, whatever order the entries are read in.
    #[test]
    fn unregistering_a_gone_worktree_takes_the_entry_that_is_not_locked() {
        let repo = init_test_repo();
        let gone = repo.path().join("wt-gone");
        add_worktree_new_branch_at(repo.path(), &gone, "gone", Some("HEAD")).unwrap();
        let gone = gone.canonicalize().unwrap();
        let admin = repo.path().join(".git/worktrees");
        let unlocked = admin.join("wt-gone");
        std::fs::write(unlocked.join("locked"), "the person's").unwrap();
        let held = repo.path().join("wt-held");
        std::fs::rename(&gone, &held).unwrap();
        unregister_gone_worktree(repo.path(), &gone).expect_err("the only entry is locked");
        assert!(unlocked.join("locked").exists(), "the locked entry stays");
        std::fs::rename(&held, &gone).unwrap();
        std::fs::remove_file(unlocked.join("locked")).unwrap();
        for copy in ["wt-gone-a", "wt-gone-b", "wt-gone-c"] {
            let locked = admin.join(copy);
            std::fs::create_dir(&locked).unwrap();
            for file in ["gitdir", "HEAD", "commondir"] {
                std::fs::copy(unlocked.join(file), locked.join(file)).unwrap();
            }
            std::fs::write(locked.join("locked"), "the person's").unwrap();
        }
        std::fs::remove_dir_all(&gone).unwrap();

        unregister_gone_worktree(repo.path(), &gone).unwrap();

        assert!(!unlocked.exists(), "the entry that is not locked goes");
        for copy in ["wt-gone-a", "wt-gone-b", "wt-gone-c"] {
            assert!(admin.join(copy).join("locked").exists(), "{copy} stays");
        }
    }

    /// Nothing registered at the path is not an error: the add that follows is
    /// free to run.
    #[test]
    fn forgetting_an_unregistered_path_is_a_no_op() {
        let repo = init_test_repo();
        forget_missing_worktree_registration(repo.path(), &repo.path().join("never-existed"))
            .expect("nothing to forget");
    }

    /// A deleted directory is gone; a directory dux cannot stat is a question
    /// it could not answer. `Path::exists()` cannot tell the two apart, and
    /// calling an unreachable mount "deleted" offers to recreate a working copy
    /// that is sitting safely where it always was.
    #[test]
    fn only_a_stat_that_says_nothing_is_there_reads_as_missing() {
        use std::os::unix::fs::PermissionsExt;

        let holder = tempfile::tempdir().unwrap();
        let gone = holder.path().join("gone");
        assert_eq!(directory_presence(&gone), DirectoryPresence::Missing);
        assert_eq!(folder_repo_status(&gone), FolderRepoStatus::Missing);
        assert_eq!(managed_worktree_status(&gone), FolderRepoStatus::Missing);

        // A parent that is a regular file: the path cannot exist, so it is gone.
        let file = holder.path().join("afile");
        std::fs::write(&file, "x").unwrap();
        let under_file = file.join("child");
        assert_eq!(directory_presence(&under_file), DirectoryPresence::Missing);
        assert_eq!(
            managed_worktree_status(&under_file),
            FolderRepoStatus::Missing
        );

        // A dangling symlink is gone too: `symlink_metadata` would answer Ok
        // here, which is why the classifier follows links.
        let dangling = holder.path().join("dangling");
        std::os::unix::fs::symlink(holder.path().join("nowhere"), &dangling).unwrap();
        assert_eq!(directory_presence(&dangling), DirectoryPresence::Missing);

        let locked = holder.path().join("locked");
        std::fs::create_dir_all(locked.join("inner")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = locked.join("inner");
        let presence = directory_presence(&unreadable);
        let folder = folder_repo_status(&unreadable);
        let managed = managed_worktree_status(&unreadable);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(presence, DirectoryPresence::Indeterminate);
        assert_eq!(
            folder,
            FolderRepoStatus::Indeterminate,
            "a folder dux cannot stat is the hedged verdict, never the deleted one"
        );
        assert_eq!(managed, FolderRepoStatus::Indeterminate);
        assert!(
            managed.quiet_reason().contains("readable"),
            "{}",
            managed.quiet_reason()
        );
    }

    /// Symlinks must not be able to fake a top level: the comparison is on
    /// canonical paths, which is what `repo_path_kind` already does.
    #[test]
    fn a_symlink_to_a_repository_root_still_reads_as_that_root() {
        let repo = init_test_repo();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("link-to-repo");
        std::os::unix::fs::symlink(repo.path(), &link).unwrap();
        assert_eq!(folder_repo_status(&link), FolderRepoStatus::WorkingRepo);
    }

    // ── SHARED VECTORS with agentWorkspace.test.ts `standaloneAgentDefaultName`
    //
    // The web's create dialog PROMISES this name in its placeholder ("defaults
    // to ..."), so the browser has to derive the same string the server will
    // actually store.
    #[test]
    fn the_default_standalone_name_is_a_valid_agent_name_converted_from_the_folder() {
        for (folder, expected) in [
            ("/home/ada/notes", "notes"),
            ("/home/ada/notes/", "notes"),
            // Every run of characters a name cannot hold becomes one dash, and
            // the ends are trimmed.
            ("/home/ada/My Notes! (2026)", "My-Notes-2026"),
            // A dash beside such a run joins it rather than doubling it; one
            // the folder already had in a row stays.
            ("/home/ada/my_project - copy", "my_project-copy"),
            ("/home/ada/a--b", "a--b"),
            // Non-ASCII text is a character a name cannot hold.
            ("/home/ada/Café notes", "Caf-notes"),
            // A name must start with a letter or digit.
            ("/home/ada/_draft_", "draft"),
            // Nothing usable left.
            ("/", "standalone-agent"),
            ("/home/ada/   ", "standalone-agent"),
            ("/home/ada/!!!", "standalone-agent"),
            ("", "standalone-agent"),
        ] {
            let name = standalone_agent_title("", Path::new(folder));
            assert_eq!(name, expected, "for {folder:?}");
            assert!(is_valid_agent_name(&name), "{name:?} for {folder:?}");
        }
        assert_eq!(
            standalone_agent_title("  sort-downloads  ", Path::new("/home/ada/notes")),
            "sort-downloads"
        );
    }

    #[test]
    fn only_a_working_repo_lets_the_changes_panel_mutate_anything() {
        assert!(FolderRepoStatus::WorkingRepo.changes_panel_works());
        assert!(FolderRepoStatus::WorkingRepo.mutations_allowed());
        for quiet in [
            FolderRepoStatus::InsideRepoRootedElsewhere,
            FolderRepoStatus::NoRepo,
            FolderRepoStatus::Indeterminate,
        ] {
            assert!(!quiet.changes_panel_works(), "{quiet:?}");
            assert!(!quiet.mutations_allowed(), "{quiet:?}");
        }
    }

    /// The upload seed follows "can git see this path", which is a DIFFERENT
    /// question from "does the changes panel work here": a folder inside
    /// somebody's repository is exactly where an unignored upload directory
    /// would pollute their status.
    #[test]
    fn the_upload_seed_follows_git_visibility_and_fails_closed_when_unsure() {
        assert!(FolderRepoStatus::WorkingRepo.git_can_see_path());
        assert!(FolderRepoStatus::InsideRepoRootedElsewhere.git_can_see_path());
        assert!(!FolderRepoStatus::NoRepo.git_can_see_path());
        assert!(
            !FolderRepoStatus::Indeterminate.git_can_see_path(),
            "when git cannot be consulted, dux writes nothing into the user's folder"
        );
    }

    /// Each quiet case says why it is quiet, and never says "git is busy",
    /// which is what today's non-repo error path would misreport.
    #[test]
    fn every_quiet_folder_says_why_in_its_own_words() {
        let inside = FolderRepoStatus::InsideRepoRootedElsewhere.quiet_reason();
        assert!(inside.contains("rooted elsewhere"), "got {inside:?}");
        let none = FolderRepoStatus::NoRepo.quiet_reason();
        assert!(none.contains("no git repository"), "got {none:?}");
        let unsure = FolderRepoStatus::Indeterminate.quiet_reason();
        assert!(unsure.contains("could not consult git"), "got {unsure:?}");
        for status in [
            FolderRepoStatus::InsideRepoRootedElsewhere,
            FolderRepoStatus::NoRepo,
            FolderRepoStatus::Indeterminate,
        ] {
            assert!(
                !status.quiet_reason().to_lowercase().contains("busy"),
                "a quiet folder is never a busy repository: {status:?}"
            );
        }
    }

    #[test]
    fn repo_path_kind_classifies_root_subdir_plain_and_bare() {
        // Catches the crux misclassifications, including offering `git init`
        // on a bare repository.
        let repo = init_test_repo();
        assert_eq!(repo_path_kind(repo.path()), RepoPathKind::WorkTreeRoot);

        let sub = repo.path().join("src");
        std::fs::create_dir(&sub).unwrap();
        match repo_path_kind(&sub) {
            RepoPathKind::InsideWorkTree { root } => {
                assert_eq!(
                    root.canonicalize().unwrap(),
                    repo.path().canonicalize().unwrap()
                );
            }
            other => panic!("subdir must classify as InsideWorkTree, got {other:?}"),
        }

        let plain = tempfile::tempdir().unwrap();
        assert_eq!(repo_path_kind(plain.path()), RepoPathKind::NotARepo);

        let bare = tempfile::tempdir().unwrap();
        let out = test_support::git_command()
            .args(["init", "--bare"])
            .current_dir(bare.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(repo_path_kind(bare.path()), RepoPathKind::BareRoot);
    }

    #[test]
    fn repo_path_kind_flags_git_internal_directories() {
        // Catches the measured ladder hole: inside `<repo>/.git`, `--git-dir`
        // succeeds, `--is-bare-repository` is false, and `--show-toplevel`
        // exits 128; without the `--is-inside-git-dir` rung this fell to
        // Indeterminate and the fail-open add gate accepted `~/repo/.git`.
        let repo = init_test_repo();
        let git_dir = repo.path().join(".git");
        assert!(
            matches!(repo_path_kind(&git_dir), RepoPathKind::InsideGitDir { .. }),
            "<repo>/.git must classify as InsideGitDir"
        );
        assert!(
            matches!(
                repo_path_kind(&git_dir.join("objects")),
                RepoPathKind::InsideGitDir { .. }
            ),
            "<repo>/.git/objects must classify as InsideGitDir"
        );
    }

    #[test]
    fn repo_path_kind_flags_bare_repo_internals() {
        // Catches registering a bare repository's internals as a project.
        let bare = tempfile::tempdir().unwrap();
        let out = test_support::git_command()
            .args(["init", "--bare"])
            .current_dir(bare.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(
            matches!(
                repo_path_kind(&bare.path().join("objects")),
                RepoPathKind::InsideGitDir { .. }
            ),
            "a bare repo's objects/ must classify as InsideGitDir"
        );
    }

    /// The decode `repo_path_kind` reads git's path answers with keeps bytes
    /// that are not UTF-8, so a repository under such a path still
    /// canonicalizes. Built in memory, so it runs on macOS too.
    #[test]
    fn a_path_git_prints_keeps_bytes_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let path = path_from_git_output(b"/base/rep\xffo\r\n");
        assert_eq!(path.as_os_str().as_bytes(), b"/base/rep\xffo");
    }

    // Linux only: APFS, the macOS file system, refuses a name that is not
    // UTF-8 (EILSEQ), so this fixture cannot be built on a Mac. The byte
    // decode runs there in `a_path_git_prints_keeps_bytes_that_are_not_utf8`.
    #[cfg(target_os = "linux")]
    #[test]
    fn repo_path_kind_classifies_repos_under_non_utf8_paths() {
        // Catches the fail-open gate bypass: `--show-toplevel` output for a
        // repo under a non-UTF8 path (legal on Linux) must be decoded from the
        // raw bytes; a lossy decode rewrites the byte to U+FFFD, fails
        // canonicalization, and falls to Indeterminate, which the add gate
        // accepts.
        use std::os::unix::ffi::OsStrExt;
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join(std::ffi::OsStr::from_bytes(b"rep\xFFo"));
        std::fs::create_dir(&repo).unwrap();
        let out = test_support::git_command()
            .arg("-C")
            .arg(&repo)
            .arg("init")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git init under a non-UTF8 path failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(repo_path_kind(&repo), RepoPathKind::WorkTreeRoot);

        let sub = repo.join("src");
        std::fs::create_dir(&sub).unwrap();
        match repo_path_kind(&sub) {
            RepoPathKind::InsideWorkTree { root } => {
                assert_eq!(root.canonicalize().unwrap(), repo.canonicalize().unwrap());
            }
            other => panic!(
                "a subdir of a non-UTF8-path repo must classify as InsideWorkTree, got {other:?}"
            ),
        }
        assert!(
            matches!(
                repo_path_kind(&repo.join(".git")),
                RepoPathKind::InsideGitDir { .. }
            ),
            "a non-UTF8-path repo's .git must classify as InsideGitDir"
        );
    }

    #[test]
    fn init_repo_creates_a_repository_and_errors_on_missing_path() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path()).expect("git init in an empty folder must succeed");
        assert!(is_git_repo(dir.path()));
        assert_eq!(repo_commit_state(dir.path()), CommitState::Unborn);

        let missing = dir.path().join("does-not-exist");
        assert!(
            init_repo(&missing).is_err(),
            "git init in a missing folder must surface an error"
        );
    }

    /// Only git's own verdict that it found no repository reads as one, never
    /// those words inside a path git repeats back, wherever they stand.
    #[test]
    fn found_no_repository_reads_gits_verdict_not_a_path() {
        assert!(found_no_repository(
            "fatal: not a git repository (or any of the parent directories): .git\n"
        ));
        assert!(found_no_repository(
            "warning: unable to access '/home/u/.config/git/attributes': Permission denied\n\
             fatal: not a git repository (or any of the parent directories): .git\n"
        ));
        assert!(!found_no_repository(
            "fatal: cannot change to '/tmp/not a git repository/x': Permission denied\n"
        ));
        assert!(!found_no_repository(
            "fatal: cannot change to '/tmp/a\nfatal: not a git repository/x': Permission denied\n"
        ));
    }

    // ── remote_default_branch tests ──────────────────────────────

    #[test]
    fn remote_default_branch_returns_none_for_local_only_repo() {
        let repo = init_test_repo();
        // A repo created with `git init` has no remotes, so origin/HEAD
        // doesn't exist and the function should return None.
        assert_eq!(remote_default_branch(repo.path()), None);
    }

    #[test]
    fn remote_default_branch_returns_branch_from_cloned_repo() {
        // Set up a "remote" bare repo and clone it, which auto-sets origin/HEAD.
        let bare_dir = tempfile::tempdir().unwrap();
        let bare = bare_dir.path();
        let run = |cwd: &Path, args: &[&str]| {
            let out = test_support::git_command()
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(bare, &["init", "--bare", "-b", "main"]);

        let staging_dir = tempfile::tempdir().unwrap();
        let staging = staging_dir.path();
        run(staging, &["clone", bare.to_str().unwrap(), "."]);
        run(staging, &["config", "user.name", "test"]);
        run(staging, &["config", "user.email", "t@t"]);
        run(staging, &["commit", "--allow-empty", "-m", "init"]);
        run(staging, &["push", "origin", "main"]);

        // Now clone the bare repo: this sets origin/HEAD automatically.
        let clone_dir = tempfile::tempdir().unwrap();
        let clone = clone_dir.path();
        run(clone, &["clone", bare.to_str().unwrap(), "."]);

        assert_eq!(remote_default_branch(clone), Some("main".to_string()),);
    }

    // ── switch_branch tests ──────────────────────────────────────

    #[test]
    fn switch_branch_switches_on_clean_tree() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "feat"]);
        assert_eq!(current_branch(repo.path()).unwrap(), "main");

        switch_branch(
            repo.path(),
            "feat",
            &crate::checkout_move::CheckoutMoveGuard::default(),
        )
        .unwrap();

        assert_eq!(current_branch(repo.path()).unwrap(), "feat");
    }

    #[test]
    fn switch_branch_errors_when_target_missing() {
        let repo = init_test_repo();
        let err = switch_branch(
            repo.path(),
            "does-not-exist",
            &crate::checkout_move::CheckoutMoveGuard::default(),
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("no branch by that name"),
            "expected failure message, got: {msg}"
        );
    }

    #[test]
    fn switch_branch_preserves_unrelated_untracked_files() {
        let repo = init_test_repo();
        run_git(repo.path(), &["branch", "feat"]);
        fs::write(repo.path().join("scratch.txt"), "unrelated\n").unwrap();

        switch_branch(
            repo.path(),
            "feat",
            &crate::checkout_move::CheckoutMoveGuard::default(),
        )
        .unwrap();

        assert_eq!(current_branch(repo.path()).unwrap(), "feat");
        assert_eq!(
            fs::read_to_string(repo.path().join("scratch.txt")).unwrap(),
            "unrelated\n"
        );
    }

    #[test]
    fn switch_branch_errors_when_unstaged_changes_would_be_overwritten() {
        let repo = init_test_repo();
        fs::write(repo.path().join("a.txt"), "main-v1\n").unwrap();
        commit_all(repo.path(), "add a.txt on main");

        // Fork feat branch with a different version of a.txt. Uses `switch
        // -c` to both create and switch to the branch; switch_branch is not
        // exercised here: that's the subject under test below.
        run_git(repo.path(), &["switch", "-c", "feat"]);
        fs::write(repo.path().join("a.txt"), "feat-v1\n").unwrap();
        commit_all(repo.path(), "modify a.txt on feat");

        run_git(repo.path(), &["switch", "main"]);
        fs::write(repo.path().join("a.txt"), "dirty\n").unwrap();

        let err = switch_branch(
            repo.path(),
            "feat",
            &crate::checkout_move::CheckoutMoveGuard::default(),
        )
        .unwrap_err();
        let msg = format!("{err:#}").to_lowercase();
        assert!(
            msg.contains("overwritten") || msg.contains("would be"),
            "expected conflict error, got: {msg}"
        );
    }

    // ── current_branch_opt tests ─────────────────────────────────

    /// A tag with the branch's name makes `symbolic-ref --short` answer
    /// `heads/develop`. Both helpers read the full ref instead, so they still
    /// name the branch, and every caller agrees with every other.
    #[test]
    fn a_tag_named_like_the_branch_does_not_change_the_branch_name() {
        let tmp = init_test_repo();
        run_git(tmp.path(), &["switch", "-q", "-c", "develop"]);
        run_git(tmp.path(), &["tag", "develop"]);

        assert_eq!(current_branch(tmp.path()).unwrap(), "develop");
        assert_eq!(
            current_branch_opt(tmp.path()).unwrap(),
            Some("develop".to_string())
        );
    }

    #[test]
    fn a_branch_name_is_the_full_ref_with_refs_heads_stripped() {
        assert_eq!(branch_name_from_head_ref(b"refs/heads/feat/x\n"), "feat/x");
        assert_eq!(
            branch_name_from_head_ref(b"refs/heads/heads/x\n"),
            "heads/x",
            "only the leading refs/heads/ goes"
        );
        assert_eq!(
            branch_name_from_head_ref(b"refs/remotes/origin/x\n"),
            "refs/remotes/origin/x",
            "a HEAD outside refs/heads never passes for a branch"
        );
    }

    #[test]
    fn current_branch_opt_returns_branch_on_normal_head() {
        let tmp = init_test_repo();
        assert_eq!(
            current_branch_opt(tmp.path()).unwrap(),
            Some("main".to_string())
        );
        // Git allows a branch name to end in Unicode whitespace, so only the
        // newline git prints may come off.
        let name = "release\u{a0}";
        run_git(tmp.path(), &["switch", "-q", "-c", name]);
        assert_eq!(
            current_branch_opt(tmp.path()).unwrap(),
            Some(name.to_string())
        );
    }

    #[test]
    fn current_branch_opt_returns_none_on_detached_head() {
        let tmp = init_test_repo();
        let p = tmp.path();
        // Create a second commit so there is a parent to detach onto.
        std::fs::write(p.join("f"), b"x").unwrap();
        run_git(p, &["add", "."]);
        run_git(p, &["commit", "-m", "second"]);
        run_git(p, &["checkout", "--detach", "HEAD~1"]);
        assert_eq!(current_branch_opt(p).unwrap(), None);
    }

    #[test]
    fn current_branch_opt_errors_on_non_repo() {
        let tmp = tempfile::tempdir().unwrap(); // not a git repo
        assert!(current_branch_opt(tmp.path()).is_err());
    }

    #[test]
    fn switch_branch_if_needed_switches_from_detached_head() {
        let tmp = init_test_repo();
        let p = tmp.path().to_path_buf();
        run_git(&p, &["checkout", "--detach", "HEAD"]);
        switch_branch_if_needed(
            &p,
            "main",
            &crate::checkout_move::CheckoutMoveGuard::default(),
        )
        .unwrap();
        assert_eq!(current_branch_opt(&p).unwrap(), Some("main".to_string()));
    }

    #[test]
    fn pull_branch_switches_to_requested_branch_before_pull() {
        let bare_dir = tempfile::tempdir().unwrap();
        let bare = bare_dir.path();
        run_git(bare, &["init", "--bare", "-b", "main"]);

        let staging_dir = tempfile::tempdir().unwrap();
        let staging = staging_dir.path();
        run_git(staging, &["clone", bare.to_str().unwrap(), "."]);
        run_git(staging, &["config", "user.name", "test"]);
        run_git(staging, &["config", "user.email", "t@t"]);
        run_git(staging, &["commit", "--allow-empty", "-m", "init"]);
        run_git(staging, &["push", "origin", "main"]);
        run_git(staging, &["switch", "-c", "feature"]);
        run_git(staging, &["commit", "--allow-empty", "-m", "feature"]);
        run_git(staging, &["push", "origin", "feature"]);

        let clone_dir = tempfile::tempdir().unwrap();
        let clone = clone_dir.path();
        run_git(clone, &["clone", bare.to_str().unwrap(), "."]);
        run_git(clone, &["switch", "feature"]);
        assert_eq!(current_branch(clone).unwrap(), "feature");

        pull_branch(
            clone,
            "main",
            &crate::checkout_move::CheckoutMoveGuard::default(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
        )
        .unwrap();

        assert_eq!(current_branch(clone).unwrap(), "main");
    }

    #[test]
    fn pull_current_branch_on_detached_head_returns_clear_error() {
        let repo = init_test_repo();
        // A second commit is required so HEAD~1 exists for the detach.
        fs::write(repo.path().join("detach.txt"), "x\n").unwrap();
        run_git(repo.path(), &["add", "detach.txt"]);
        run_git(repo.path(), &["commit", "-m", "second commit"]);
        run_git(repo.path(), &["checkout", "--detach", "HEAD~1"]);

        let err = pull_current_branch(
            repo.path(),
            &crate::checkout_move::CheckoutMoveGuard::default(),
            TEST_NETWORK_TIMEOUT,
            StartedBy::User,
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("detached"),
            "expected 'detached' in error, got: {msg}"
        );
        assert!(
            !msg.contains("symbolic-ref"),
            "expected no 'symbolic-ref' in error, got: {msg}"
        );
    }

    #[test]
    fn push_on_detached_head_returns_clear_error() {
        let repo = init_test_repo();
        // A second commit is required so HEAD~1 exists for the detach.
        fs::write(repo.path().join("detach.txt"), "x\n").unwrap();
        run_git(repo.path(), &["add", "detach.txt"]);
        run_git(repo.path(), &["commit", "-m", "second commit"]);
        run_git(repo.path(), &["checkout", "--detach", "HEAD~1"]);

        let err = push(repo.path(), TEST_NETWORK_TIMEOUT, StartedBy::User).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("detached"),
            "expected 'detached' in error, got: {msg}"
        );
        assert!(
            !msg.contains("symbolic-ref"),
            "expected no 'symbolic-ref' in error, got: {msg}"
        );
    }

    /// The two rules must not have leaked into each other. Everything below is
    /// something a PERSON may type into the pull request field, and every one of
    /// them must be refused as a project's CONFIGURED address, which git alone
    /// decides. This is the safety property that keeps the leniency from naming
    /// a different repository than the one on disk.
    #[test]
    fn independent_check_lenient_typed_forms_are_not_configured_addresses() {
        // Only the forms git itself does NOT accept as an address. A plain
        // `https://host/owner/repo` is a real address and legitimately parses as
        // both, which is not a leak.
        let lenient = [
            "example/application",
            "github.com/example/application",
            "https://github.com/example/application/issues",
            "https://github.com/example/application/security/dependabot",
            "https://github.com/example/application/this/is/a/made/up/path",
        ];
        for raw in lenient {
            assert!(
                crate::pr_reference::parse_typed_reference(raw).is_ok(),
                "a person may type this: {raw}"
            );
            assert_eq!(
                parse_github_remote(raw),
                None,
                "but it must NEVER be read as a configured address: {raw}"
            );
        }
        for both in [
            "git@github.com:example/application.git",
            "https://github.com/example/application",
        ] {
            assert!(
                parse_github_remote(both).is_some(),
                "a real address must still parse: {both}"
            );
            assert!(
                crate::pr_reference::parse_typed_reference(both).is_ok(),
                "and a person may equally type it: {both}"
            );
        }
    }

    /// `file_status`: the per-path porcelain lookup behind the web editor's
    /// file-info panel.
    mod file_status_tests {
        use super::*;

        /// A repository with one committed file, so a status lookup has both a
        /// clean and a dirty case to report on.
        fn repo_with_commit() -> tempfile::TempDir {
            let dir = init_test_repo_no_commit();
            let p = dir.path().to_path_buf();
            let run = |args: &[&str]| {
                let out = test_support::git_command()
                    .args(args)
                    .current_dir(&p)
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "git {:?} failed: {}",
                    args,
                    String::from_utf8_lossy(&out.stderr)
                );
            };
            std::fs::write(dir.path().join("tracked.txt"), "one\n").unwrap();
            run(&["add", "tracked.txt"]);
            run(&["commit", "-m", "init"]);
            dir
        }

        #[test]
        fn a_directory_that_is_not_a_repository_reports_none() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a.txt"), "x\n").unwrap();
            assert_eq!(file_status(dir.path(), "a.txt").unwrap(), None);
        }

        #[test]
        fn an_unmodified_tracked_file_reports_no_codes() {
            let dir = repo_with_commit();
            let st = file_status(dir.path(), "tracked.txt").unwrap().unwrap();
            assert_eq!(st.staged, None);
            assert_eq!(st.unstaged, None);
        }

        #[test]
        fn a_modified_file_reports_an_unstaged_code() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join("tracked.txt"), "two\n").unwrap();
            let st = file_status(dir.path(), "tracked.txt").unwrap().unwrap();
            assert_eq!(st.staged, None);
            assert_eq!(st.unstaged.as_deref(), Some("M"));
        }

        #[test]
        fn an_untracked_file_reports_the_question_mark_code() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join("fresh.txt"), "new\n").unwrap();
            let st = file_status(dir.path(), "fresh.txt").unwrap().unwrap();
            assert_eq!(st.unstaged.as_deref(), Some("?"));
        }

        /// The lookup is scoped to the ONE path asked about: a sibling being
        /// dirty must never colour this file's answer.
        #[test]
        fn the_lookup_is_scoped_to_the_requested_path() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join("noisy.txt"), "unrelated\n").unwrap();
            let st = file_status(dir.path(), "tracked.txt").unwrap().unwrap();
            assert_eq!(st.unstaged, None, "a dirty sibling must not leak in");
        }

        /// The pathspec is passed with the `:(literal)` magic prefix, so a name
        /// containing a glob metacharacter matches ITSELF and not whatever the
        /// glob would have matched. Without it, asking about `star[1].txt`
        /// silently answers about `star1.txt`.
        #[test]
        fn a_glob_metacharacter_in_the_name_matches_only_that_file() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join("star1.txt"), "decoy\n").unwrap();
            let st = file_status(dir.path(), "star[1].txt").unwrap().unwrap();
            assert_eq!(
                st.unstaged, None,
                "a literal pathspec must not match the decoy the glob would"
            );
            std::fs::write(dir.path().join("star[1].txt"), "real\n").unwrap();
            let st = file_status(dir.path(), "star[1].txt").unwrap().unwrap();
            assert_eq!(st.unstaged.as_deref(), Some("?"));
        }

        /// A leading dash must be read as a PATH, not as an option. The `--`
        /// separator is what guarantees it; without it git would try to parse
        /// `--force` as a flag.
        #[test]
        fn a_name_that_looks_like_an_option_is_read_as_a_path() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join("--force"), "dashy\n").unwrap();
            let st = file_status(dir.path(), "--force").unwrap().unwrap();
            assert_eq!(st.unstaged.as_deref(), Some("?"));
        }

        #[test]
        fn a_non_latin_name_is_reported_unchanged() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join("файл.txt"), "текст\n").unwrap();
            let st = file_status(dir.path(), "файл.txt").unwrap().unwrap();
            assert_eq!(st.unstaged.as_deref(), Some("?"));
        }

        /// An IGNORED file is listed by no `git status` at all, so a status
        /// lookup alone cannot tell it apart from a clean tracked file. This
        /// is the measurement the separate ignore probe exists for.
        #[test]
        fn an_ignored_file_is_invisible_to_the_status_lookup() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join(".gitignore"), "node_modules/\n").unwrap();
            std::fs::create_dir(dir.path().join("node_modules")).unwrap();
            std::fs::write(dir.path().join("node_modules/a.js"), "x\n").unwrap();
            let st = file_status(dir.path(), "node_modules/a.js")
                .unwrap()
                .unwrap();
            assert_eq!(
                (st.staged, st.unstaged),
                (None, None),
                "status says nothing about an ignored file, which is why it needs its own probe"
            );
        }

        #[test]
        fn path_is_ignored_answers_yes_for_an_ignored_file_and_no_for_a_tracked_one() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join(".gitignore"), "node_modules/\n*.log\n").unwrap();
            std::fs::create_dir(dir.path().join("node_modules")).unwrap();
            std::fs::write(dir.path().join("node_modules/a.js"), "x\n").unwrap();
            std::fs::write(dir.path().join("debug.log"), "x\n").unwrap();
            assert!(path_is_ignored(dir.path(), "node_modules/a.js").unwrap());
            assert!(path_is_ignored(dir.path(), "debug.log").unwrap());
            assert!(!path_is_ignored(dir.path(), "tracked.txt").unwrap());
            assert!(!path_is_ignored(dir.path(), ".gitignore").unwrap());
        }

        /// A TRACKED file that also matches an ignore rule is not ignored, and
        /// `check-ignore` says so because it consults the index by default.
        #[test]
        fn a_tracked_file_matching_an_ignore_rule_is_not_ignored() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join(".gitignore"), "tracked.txt\n").unwrap();
            assert!(!path_is_ignored(dir.path(), "tracked.txt").unwrap());
        }

        /// A leading dash must be read as a PATH here too: `--` is what
        /// guarantees it, and `check-ignore` cannot take the `:(literal)`
        /// magic `file_status` uses (MEASURED: git 2.55 answers "pathspec
        /// magic not supported by this command" and exits 128).
        #[test]
        fn path_is_ignored_reads_a_dash_leading_name_as_a_path() {
            let dir = repo_with_commit();
            std::fs::write(dir.path().join(".gitignore"), "--force\n").unwrap();
            std::fs::write(dir.path().join("--force"), "x\n").unwrap();
            assert!(path_is_ignored(dir.path(), "--force").unwrap());
        }

        #[test]
        fn repository_root_names_the_repository_that_owns_a_directory() {
            let dir = repo_with_commit();
            let root = repository_root(dir.path()).unwrap().unwrap();
            assert_eq!(
                root.canonicalize().unwrap(),
                dir.path().canonicalize().unwrap()
            );
        }

        #[test]
        fn repository_root_is_none_outside_any_repository() {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(repository_root(dir.path()).unwrap(), None);
        }

        /// A NESTED repository is what makes this question load-bearing: the
        /// outer repository lists nothing for anything inside it, so without
        /// asking who owns the path a vendored clone reads as unmodified.
        #[test]
        fn a_nested_repository_reports_its_own_root_not_the_outer_one() {
            let outer = repo_with_commit();
            let inner = outer.path().join("vendor");
            std::fs::create_dir(&inner).unwrap();
            let out = test_support::git_command()
                .args(["init", "-b", "main"])
                .current_dir(&inner)
                .output()
                .unwrap();
            assert!(out.status.success());
            std::fs::write(inner.join("inner.txt"), "x\n").unwrap();

            let st = file_status(outer.path(), "vendor/inner.txt")
                .unwrap()
                .unwrap();
            assert_eq!(
                (st.staged, st.unstaged),
                (None, None),
                "the outer repository sees nothing inside a nested one"
            );
            let root = repository_root(&inner).unwrap().unwrap();
            assert_eq!(root.canonicalize().unwrap(), inner.canonicalize().unwrap());
            assert_ne!(
                root.canonicalize().unwrap(),
                outer.path().canonicalize().unwrap()
            );
        }
    }

    /// The dangling-symlink branch of [`resolve_worktree_path`]: `exists()`
    /// follows the link, so a link whose target has been removed skipped every
    /// containment check.
    mod dangling_symlink_tests {
        use super::*;

        #[test]
        fn a_dangling_symlink_pointing_out_of_the_worktree_is_refused() {
            let wt = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink("/root/.ssh/id_ed25519", wt.path().join("secret")).unwrap();
            let err = resolve_worktree_path(wt.path(), "secret").unwrap_err();
            assert!(
                err.to_string().contains("escapes worktree"),
                "unexpected error: {err}"
            );
        }

        /// A relative target is resolved against the LINK's directory, not the
        /// worktree root, or `../../etc/shadow` from a subdirectory would look
        /// contained.
        #[test]
        fn a_dangling_relative_symlink_climbing_out_is_refused() {
            let wt = tempfile::tempdir().unwrap();
            std::fs::create_dir(wt.path().join("sub")).unwrap();
            std::os::unix::fs::symlink("../../elsewhere/gone.txt", wt.path().join("sub/link"))
                .unwrap();
            let err = resolve_worktree_path(wt.path(), "sub/link").unwrap_err();
            assert!(
                err.to_string().contains("escapes worktree"),
                "unexpected error: {err}"
            );
        }

        /// A dangling link that stays INSIDE the worktree is legitimate (the
        /// file it names may be about to be created) and must still resolve.
        #[test]
        fn a_dangling_symlink_staying_inside_the_worktree_still_resolves() {
            let wt = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink("not-yet.txt", wt.path().join("link")).unwrap();
            assert!(resolve_worktree_path(wt.path(), "link").is_ok());
        }

        #[test]
        fn a_dangling_symlink_into_the_git_directory_is_refused() {
            let wt = tempfile::tempdir().unwrap();
            std::fs::create_dir(wt.path().join(".git")).unwrap();
            std::os::unix::fs::symlink(".git/gone", wt.path().join("link")).unwrap();
            let err = resolve_worktree_path(wt.path(), "link").unwrap_err();
            assert!(
                err.to_string().contains("git directory"),
                "unexpected error: {err}"
            );
        }

        /// A path that simply does not exist is not a symlink and keeps taking
        /// the permissive branch: creating a new file depends on it.
        #[test]
        fn a_plain_missing_path_is_still_allowed_through() {
            let wt = tempfile::tempdir().unwrap();
            assert!(resolve_worktree_path(wt.path(), "brand-new.txt").is_ok());
        }

        #[test]
        fn an_in_worktree_symlink_loop_resolves_at_the_link_itself() {
            let wt = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink("loop-b", wt.path().join("loop-a")).unwrap();
            std::os::unix::fs::symlink("loop-a", wt.path().join("loop-b")).unwrap();
            assert_eq!(
                resolve_worktree_path(wt.path(), "loop-a").unwrap(),
                wt.path().join("loop-a")
            );
        }

        #[test]
        fn a_link_to_an_unreadable_in_worktree_target_resolves_at_the_link_itself() {
            use std::os::unix::fs::PermissionsExt;

            if rustix::process::geteuid().is_root() {
                return;
            }
            let wt = tempfile::tempdir().unwrap();
            let locked = wt.path().join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::write(locked.join("secret.txt"), "hi\n").unwrap();
            std::os::unix::fs::symlink("locked/secret.txt", wt.path().join("link")).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

            let res = resolve_worktree_path(wt.path(), "link");
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

            assert_eq!(res.unwrap(), wt.path().join("link"));
        }

        #[test]
        fn an_unsearchable_directory_returns_an_io_error_not_escapes_worktree() {
            use std::os::unix::fs::PermissionsExt;

            if rustix::process::geteuid().is_root() {
                return;
            }
            let wt = tempfile::tempdir().unwrap();
            let sub = wt.path().join("sub");
            std::fs::create_dir(&sub).unwrap();
            std::os::unix::fs::symlink("missing", sub.join("link")).unwrap();
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o000)).unwrap();
            let res = resolve_worktree_path(wt.path(), "sub/link");
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();

            let err = res.expect_err("an unsearchable parent must fail");
            assert!(
                err.chain()
                    .find_map(|c| c.downcast_ref::<crate::worktree_file::WorktreePathError>())
                    .is_none(),
                "a permission error must not be reported as escaping: {err:?}"
            );
            let io_err = err
                .chain()
                .find_map(|c| c.downcast_ref::<std::io::Error>())
                .expect("a permission error must carry its io::Error");
            assert_eq!(io_err.kind(), std::io::ErrorKind::PermissionDenied);
        }

        #[test]
        fn a_vanished_worktree_during_containment_returns_not_found_not_escapes() {
            let wt = tempfile::tempdir().unwrap();
            let gone = wt.path().join("vanished");
            let err = check_canonical_under_worktree(&gone, &gone.join("a.txt"), "a.txt")
                .expect_err("a vanished worktree must fail");
            assert!(
                err.chain()
                    .find_map(|c| c.downcast_ref::<crate::worktree_file::WorktreePathError>())
                    .is_none(),
                "a vanished worktree must not be reported as escaping: {err:?}"
            );
            let io_err = err
                .chain()
                .find_map(|c| c.downcast_ref::<std::io::Error>())
                .expect("a vanished worktree must carry its io::Error");
            assert_eq!(io_err.kind(), std::io::ErrorKind::NotFound);
        }

        #[test]
        fn a_path_through_an_escaping_link_pointing_back_in_is_refused() {
            let parent = tempfile::tempdir().unwrap();
            let wt = parent.path().join("wt");
            let outside = parent.path().join("outside");
            std::fs::create_dir_all(wt.join("sub")).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(wt.join("inside.txt"), "hi\n").unwrap();
            std::fs::write(wt.join("sub/file.txt"), "hi\n").unwrap();

            std::os::unix::fs::symlink(&outside, wt.join("out")).unwrap();
            std::os::unix::fs::symlink(wt.join("inside.txt"), outside.join("back")).unwrap();
            std::os::unix::fs::symlink(wt.join("sub"), outside.join("back_dir")).unwrap();
            std::os::unix::fs::symlink("..", wt.join("up")).unwrap();

            for rel in ["out/back", "out/back_dir/file.txt", "up/wt/inside.txt"] {
                let err = resolve_worktree_path(&wt, rel).expect_err(rel);
                assert!(
                    matches!(
                        err.downcast_ref::<crate::worktree_file::WorktreePathError>(),
                        Some(crate::worktree_file::WorktreePathError::EscapesWorktree { .. })
                    ),
                    "{rel}: expected EscapesWorktree, got {err:?}"
                );
            }
        }

        #[test]
        fn a_non_looping_link_visited_twice_is_not_treated_as_a_loop() {
            let wt = tempfile::tempdir().unwrap();
            let real_wt = std::fs::canonicalize(wt.path()).unwrap();
            let outside = tempfile::tempdir().unwrap();
            std::fs::create_dir(wt.path().join("dir")).unwrap();
            std::fs::write(wt.path().join("dir/real.txt"), "ok\n").unwrap();
            std::os::unix::fs::symlink("dir", wt.path().join("a")).unwrap();
            std::os::unix::fs::symlink("../a/escape", wt.path().join("dir/b")).unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("missing.txt"),
                wt.path().join("dir/escape"),
            )
            .unwrap();
            std::os::unix::fs::symlink("../a/real.txt", wt.path().join("dir/ok")).unwrap();

            assert_eq!(
                walk_worktree_path(&real_wt, "a/b"),
                WalkOutcome::EscapesWorktree,
                "a -> dir -> b -> ../a/escape -> outside must not be misread as an in-tree loop"
            );
            let err = resolve_worktree_path(wt.path(), "a/b").expect_err("a/b escapes");
            assert!(
                matches!(
                    err.downcast_ref::<crate::worktree_file::WorktreePathError>(),
                    Some(crate::worktree_file::WorktreePathError::EscapesWorktree { .. })
                ),
                "expected EscapesWorktree, got {err:?}"
            );
            assert_eq!(
                walk_worktree_path(&real_wt, "a/ok"),
                WalkOutcome::StaysInside,
                "a -> dir -> ok -> ../a/real.txt stays inside"
            );
        }

        #[test]
        fn link_through_external_alias_to_worktree_matches_alias_to_parent() {
            let parent = tempfile::tempdir().unwrap();
            let wt = parent.path().join("wt");
            std::fs::create_dir_all(wt.join(".git")).unwrap();
            std::fs::write(wt.join("inside.txt"), "inside\n").unwrap();
            std::fs::write(wt.join(".git/config"), "[core]\n").unwrap();
            std::fs::write(parent.path().join("outside.txt"), "outside\n").unwrap();

            let wtlink = parent.path().join("wtlink");
            let plink = parent.path().join("plink");
            std::os::unix::fs::symlink(&wt, &wtlink).unwrap();
            std::os::unix::fs::symlink(parent.path(), &plink).unwrap();

            std::os::unix::fs::symlink(wtlink.join("inside.txt"), wt.join("self_in")).unwrap();
            std::os::unix::fs::symlink(plink.join("wt/inside.txt"), wt.join("p_in")).unwrap();
            std::os::unix::fs::symlink(wtlink.join("../outside.txt"), wt.join("self_out")).unwrap();
            std::os::unix::fs::symlink(plink.join("outside.txt"), wt.join("p_out")).unwrap();
            std::os::unix::fs::symlink(wtlink.join(".git/config"), wt.join("self_git")).unwrap();
            std::os::unix::fs::symlink(plink.join("wt/.git/config"), wt.join("p_git")).unwrap();

            for rel in ["self_in", "p_in"] {
                assert!(
                    resolve_worktree_path(&wt, rel).is_ok(),
                    "{rel} resolves inside the worktree and must be allowed"
                );
                let (_, is_git, is_outside) =
                    crate::worktree_file::resolve_worktree_path_for_read(&wt, rel)
                        .expect("in-tree link readable");
                assert!(!is_git && !is_outside, "{rel}: must stay inside");
            }

            for rel in ["self_out", "p_out"] {
                let err = resolve_worktree_path(&wt, rel).expect_err(rel);
                assert!(
                    matches!(
                        err.downcast_ref::<crate::worktree_file::WorktreePathError>(),
                        Some(crate::worktree_file::WorktreePathError::EscapesWorktree { .. })
                    ),
                    "{rel}: expected EscapesWorktree, got {err:?}"
                );
                let (_, _, is_outside) =
                    crate::worktree_file::resolve_worktree_path_for_read(&wt, rel)
                        .expect("read reports outside");
                assert!(is_outside, "{rel}: must report outside");
            }

            for rel in ["self_git", "p_git"] {
                let err = resolve_worktree_path(&wt, rel).expect_err(rel);
                assert!(
                    matches!(
                        err.downcast_ref::<crate::worktree_file::WorktreePathError>(),
                        Some(crate::worktree_file::WorktreePathError::GitDirectory { .. })
                    ),
                    "{rel}: expected GitDirectory, got {err:?}"
                );
            }
        }
    }
}
