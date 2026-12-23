//! The sentences both surfaces say about a working copy that is gone from disk,
//! and about putting one back, in one place so the two surfaces cannot drift.

use std::path::Path;

use anyhow::{Result, anyhow};

use crate::home_path::shorten_home;
use crate::prose::Prose;

/// What recreating a working copy did to the agent's branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecreatedBranch {
    /// The branch was still in the repository and is checked out again. The
    /// agent's commits are exactly where it left them.
    CheckedOut,
    /// The branch was gone locally but still on the remote, so it was created again
    /// from the remote-tracking ref, holding everything that had been pushed.
    RecreatedFromRemote(String),
    /// The branch was gone everywhere, so it was created again from the project's
    /// source branch, holding none of its old commits.
    RecreatedFrom(String),
}

/// The refusal when something already occupies the folder dux was about to check a
/// branch out into: dux leaves whatever is there alone.
pub(crate) fn occupied_folder_refusal(folder: &Path, then: &str) -> crate::status_text::StatusText {
    crate::status_text![
        q(shorten_home(folder)),
        format!(" already exists, so dux left it alone. {then}")
    ]
}

/// The agent a recreate puts the working copy back for, as the recreate checks that a
/// worktree git still registers at its path is the agent's.
#[derive(Clone, Debug)]
pub struct RecreateOwner {
    /// Who made the agent's branch.
    pub provenance: crate::model::BranchProvenance,
    /// The branch the agent was born on, as its history records it.
    pub birth: Option<crate::branch_history::BranchHistoryEntry>,
    /// When the agent was created.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// The agent's history of the branch dux last followed its worktree onto, while its record
    /// is live at the working copy's path; `None` when no live record of the agent's is there.
    pub recorded: Option<crate::branch_history::BranchHistoryEntry>,
}

/// The refusal when git still registers a worktree at `folder`, on `branch` or detached, that
/// dux cannot show is the agent's own on the branch dux created for it: dux leaves git's
/// registration and the branch alone.
fn registered_elsewhere_refusal(
    folder: &Path,
    branch: Option<&str>,
) -> crate::status_text::StatusText {
    let lead = crate::status_text![
        "git still registers a worktree at ",
        n(shorten_home(folder))
    ];
    let lead = if let Some(branch) = branch {
        crate::status_text![
            lead,
            " on branch ",
            q(branch),
            ", which dux cannot show it created for this agent, so dux left git's registration \
             and that branch as they are"
        ]
    } else {
        crate::status_text![
            lead,
            " with no branch checked out, so dux left git's registration as it is"
        ]
    };
    crate::status_text![
        lead,
        " and put no working copy there. If that worktree is gone for good, clear git's \
         registration of it alone with ",
        n(format!(
            "git worktree remove {}",
            crate::shell_quote::single_quote(&folder.to_string_lossy())
        )),
        ", then recreate the working copy; delete this agent if you no longer need it."
    ]
}

/// The refusal when the registration git holds at `folder` is locked: dux removes no
/// registration the person locked.
fn locked_registration_refusal(folder: &Path) -> crate::status_text::StatusText {
    crate::status_text![
        "git's registration of the worktree at ",
        n(shorten_home(folder)),
        " is locked, so dux left it as it is and put no working copy there. If that worktree \
         is gone for good, unlock it with ",
        n("git worktree unlock"),
        ", then recreate the working copy."
    ]
}

/// Put a managed working copy back at the same path, from the branch it already
/// names: the coding CLIs key their conversation history by directory path.
///
/// # Errors
///
/// Fails when something already occupies the path, or a git step to check the
/// branch out again fails.
pub fn recreate_working_copy(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
    source_branch: &str,
    owner: &RecreateOwner,
) -> Result<RecreatedBranch> {
    match crate::git::directory_presence(worktree_path) {
        crate::git::DirectoryPresence::Missing => {}
        crate::git::DirectoryPresence::Present => {
            return Err(anyhow!(
                "{}",
                occupied_folder_refusal(
                    worktree_path,
                    "Move or remove it if you want dux to check the branch out there again."
                )
            ));
        }
        // Fail closed like the verdict: an indeterminate stat means dux cannot know
        // whether the old copy is still here, so it checks no branch out over it.
        crate::git::DirectoryPresence::Indeterminate => {
            return Err(anyhow!(
                "dux could not read {}, so it does not know whether the old working copy is still \
                 there and left it alone. Check that the path is readable and that whatever it \
                 lives on is mounted, then try again.",
                shorten_home(worktree_path)
            ));
        }
    }
    // git still registers the deleted directory and holds the branch checked out
    // there; only this path's registration is forgotten, not a repository-wide prune, never
    // one the person locked, and only while it is the agent's own worktree on its branch: one
    // its live record says it is on, or the branch dux created for it.
    if let Some(listed) = crate::git::listed_worktree_at(repo_path, worktree_path)? {
        if listed.locked {
            return Err(anyhow!("{}", locked_registration_refusal(worktree_path)));
        }
        let on = listed.branch_name.as_deref();
        let recorded = owner.recorded.as_ref().is_some_and(|entry| {
            entry.name == branch_name
                && entry.identity.is_some()
                && crate::branch_history::sameness(repo_path, entry)
                    == crate::branch_history::SameBranch::Yes
        });
        if on != Some(branch_name)
            || !(recorded
                || crate::branch_history::created_for_the_agent(
                    repo_path,
                    branch_name,
                    owner.birth.as_ref(),
                    owner.provenance,
                    owner.created_at,
                ))
        {
            return Err(anyhow!(
                "{}",
                registered_elsewhere_refusal(worktree_path, on)
            ));
        }
    }
    crate::git::forget_missing_worktree_registration(repo_path, worktree_path)?;
    // Local only: a remote-tracking ref would check out a detached HEAD. A branch
    // gone locally but on the remote gets its own arm, since its pushed commits survive.
    match crate::git::branch_exists(repo_path, branch_name) {
        Some(crate::git::BranchLocation::Local) => {
            crate::git::add_worktree_existing_branch_at(repo_path, worktree_path, branch_name)?;
            Ok(RecreatedBranch::CheckedOut)
        }
        Some(crate::git::BranchLocation::Remote) => {
            let remote_ref = format!("refs/remotes/origin/{branch_name}");
            crate::git::add_worktree_new_branch_at(
                repo_path,
                worktree_path,
                branch_name,
                Some(&remote_ref),
            )?;
            Ok(RecreatedBranch::RecreatedFromRemote(format!(
                "origin/{branch_name}"
            )))
        }
        None => {
            crate::git::add_worktree_new_branch_at(
                repo_path,
                worktree_path,
                branch_name,
                Some(source_branch),
            )?;
            Ok(RecreatedBranch::RecreatedFrom(source_branch.to_string()))
        }
    }
}

/// Test builds only: an agent created now on `branch`, which dux made for it, as a recreate
/// checks it.
#[cfg(test)]
pub(crate) fn owner_for_tests(branch: &str) -> RecreateOwner {
    RecreateOwner {
        provenance: crate::model::BranchProvenance::CreatedByDux,
        birth: Some(crate::branch_history::BranchHistoryEntry::born(
            branch.to_string(),
            None,
            None,
        )),
        created_at: chrono::Utc::now(),
        recorded: None,
    }
}

/// Why the changes region is quiet for a MANAGED agent whose working copy is gone,
/// with its path as a name chip.
pub(crate) fn missing_working_copy_prose(worktree: &Path) -> Prose {
    Prose::new()
        .text("The working copy at ")
        .name(shorten_home(worktree))
        .text(
            " no longer exists on disk, so dux cannot show this agent's changes. Anything still \
             running in it keeps running in a directory that is gone, and this agent cannot \
             restart or resume here until the working copy is recreated.",
        )
}

/// Why the changes region is quiet for a MANAGED agent whose working copy is gone.
pub(crate) fn missing_working_copy_reason(worktree: &Path) -> String {
    missing_working_copy_prose(worktree).plain()
}

/// Why the changes region is quiet for a managed agent whose working copy dux
/// could not stat, with its path as a name chip.
pub(crate) fn unreachable_working_copy_prose(worktree: &Path) -> Prose {
    Prose::new()
        .text("dux could not read the working copy at ")
        .name(shorten_home(worktree))
        .text(
            ", so it cannot say whether this agent has changes. Check that the path is readable \
             and that whatever it lives on is mounted, then reopen this panel.",
        )
}

/// The same fact for a STANDALONE agent, with its folder path as a name chip.
pub(crate) fn missing_folder_prose(folder: &Path) -> Prose {
    Prose::new()
        .text("The folder ")
        .name(shorten_home(folder))
        .text(
            " no longer exists on disk, so dux cannot show this agent's changes. Anything still \
             running in it keeps running in a directory that is gone. Restore the folder, or \
             delete this agent and create a new one pointing at the folder you want.",
        )
}

/// The same fact for an agent in a worktree the person made, which dux does
/// not recreate, with its path as a name chip.
pub(crate) fn missing_external_worktree_prose(worktree: &Path) -> Prose {
    Prose::new()
        .text("The worktree ")
        .name(shorten_home(worktree))
        .text(
            " no longer exists on disk, so dux cannot show this agent's changes. Anything still \
             running in it keeps running in a directory that is gone. You made this worktree, \
             so dux does not recreate it: bring it back with git, or delete this agent.",
        )
}

/// What is wrong with a worktree the person made, by the probe's `status`, with
/// its path as a name chip; `None` while it is a worktree of its project's
/// repository. dux never recreates it, so the remedy is git or a delete.
pub(crate) fn external_worktree_state_prose(
    worktree: &Path,
    status: crate::git::FolderRepoStatus,
) -> Option<Prose> {
    let path = shorten_home(worktree);
    match status {
        crate::git::FolderRepoStatus::WorkingRepo => None,
        crate::git::FolderRepoStatus::Missing => {
            Some(Prose::new().text("The worktree ").name(path).text(
                " no longer exists on disk. You made it, so dux does not recreate it: \
                     bring it back with git, or delete this agent.",
            ))
        }
        crate::git::FolderRepoStatus::NoRepo => {
            Some(Prose::new().text("The folder ").name(path).text(
                " is no longer a git worktree. Bring the worktree back with git, or \
                     delete this agent.",
            ))
        }
        crate::git::FolderRepoStatus::InsideRepoRootedElsewhere => {
            Some(Prose::new().text("The folder ").name(path).text(
                " is no longer a worktree of this agent's project: git reads it as part \
                     of another repository or working tree. Bring the project's worktree back \
                     there with git, or delete this agent.",
            ))
        }
        crate::git::FolderRepoStatus::Indeterminate => Some(
            Prose::new()
                .text("dux could not tell whether ")
                .name(path)
                .text(
                    " is still a worktree of this agent's project. Check that the path is \
                     readable and that whatever it lives on is mounted, then try again.",
                ),
        ),
        crate::git::FolderRepoStatus::Unprobed => Some(
            Prose::new()
                .text("dux is still looking at ")
                .name(path)
                .text(
                    " to see whether it is a worktree of this agent's project. Try again in \
                     a moment.",
                ),
        ),
    }
}

/// The refusal a branch feature gives an agent in a worktree the person made
/// while it is not a worktree of its project's repository: `state`, from
/// [`external_worktree_state_prose`], after `feature` named as the standalone
/// refusal names it ("push", "pull into").
pub(crate) fn external_worktree_refusal(agent_name: &str, feature: &str, state: Prose) -> Prose {
    Prose::new()
        .text(format!("dux cannot {feature} agent "))
        .quoted(agent_name)
        .text(". ")
        .then(state)
}

/// Why dux cannot tell whether a worktree the person made is still its
/// project's: the project's own folder is gone. Both paths are name chips.
pub(crate) fn project_gone_prose(worktree: &Path, project: &Path) -> Prose {
    Prose::new()
        .text("The project's folder ")
        .name(shorten_home(project))
        .text(" no longer exists on disk, so dux cannot tell whether ")
        .name(shorten_home(worktree))
        .text(
            " is still one of its worktrees. Put the project's folder back, or delete this \
             agent.",
        )
}

/// The project-gone sentence in place of an undecided verdict, when the last
/// look at `project` found it gone; reads nothing from disk.
fn project_gone_instead(
    worktree: &Path,
    project: Option<&Path>,
    status: crate::git::FolderRepoStatus,
) -> Option<Prose> {
    let project = project?;
    (status == crate::git::FolderRepoStatus::Indeterminate
        && crate::folder_wait::known_gone(project))
    .then(|| project_gone_prose(worktree, project))
}

/// [`external_worktree_state_prose`], saying so when it is the project's own
/// folder at `project` that is gone.
pub(crate) fn external_worktree_state_at(
    worktree: &Path,
    project: Option<&Path>,
    status: crate::git::FolderRepoStatus,
) -> Option<Prose> {
    project_gone_instead(worktree, project, status)
        .or_else(|| external_worktree_state_prose(worktree, status))
}

/// [`quiet_reason_prose`] for a worktree the person made, saying so when it is
/// the project's own folder at `project` that is gone.
pub fn external_worktree_quiet_prose(
    worktree: &Path,
    project: Option<&Path>,
    status: crate::git::FolderRepoStatus,
) -> Option<Prose> {
    project_gone_instead(worktree, project, status).or_else(|| {
        quiet_reason_prose(status, worktree, crate::model::AgentWorkspaceKind::External)
    })
}

/// A managed working copy that is there but is no longer a git worktree's
/// top level, so git run in it would act on whatever holds it.
pub(crate) fn managed_not_a_worktree_prose(worktree: &Path) -> Prose {
    Prose::new()
        .text("The working copy ")
        .name(shorten_home(worktree))
        .text(
            " is no longer a git worktree of its own, so git there would act on whatever \
             holds it. Put the worktree back with git, or delete this agent.",
        )
}

/// The refusal when git, asked right before a command, found an agent's
/// folder no longer what dux last found it: dux did not `doing` ("push",
/// "stage the file"), then `state` says what is there.
pub(crate) fn folder_check_refusal(agent_name: &str, doing: Prose, state: Prose) -> Prose {
    Prose::new()
        .text("dux did not ")
        .then(doing)
        .text(" for agent ")
        .quoted(agent_name)
        .text(". ")
        .then(state)
}

/// What the person can do once a look found a folder other than the one dux made at an
/// agent's working copy: the folder dux made coming back is the one way dux works there again.
const REPLACED_WORKING_COPY_REMEDY: &str = " is the one it made; put the folder dux made back there, or delete the agent if you no \
     longer need it.";

/// The refusal of `doing` ("stage the file", "push") in agent `agent_name`'s working copy at
/// `folder` once a look found a folder there other than the one dux made: dux cannot confirm
/// the folder is its own, so it reads and writes nothing there.
pub(crate) fn replaced_working_copy_write_refusal(
    agent_name: &str,
    doing: Prose,
    folder: &Path,
) -> Prose {
    Prose::new()
        .text("dux did not ")
        .then(doing)
        .text(" for agent ")
        .quoted(agent_name)
        .text(" because it cannot confirm the folder at ")
        .name(shorten_home(folder))
        .text(REPLACED_WORKING_COPY_REMEDY)
}

/// Why nothing dux does reaches agent `agent_name`'s working copy at `folder` once a look found
/// a folder there other than the one dux made.
pub(crate) fn replaced_working_copy_prose(agent_name: &str, folder: &Path) -> Prose {
    Prose::new()
        .text("dux leaves the working copy of agent ")
        .quoted(agent_name)
        .text(" alone because it cannot confirm the folder at ")
        .name(shorten_home(folder))
        .text(REPLACED_WORKING_COPY_REMEDY)
}

/// When dux reads an agent's worktree record again after a read of it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RecordReread {
    /// At the next branch check and at the next start.
    AtBranchCheck,
    /// Branch checks are turned off: at the next start or the next change to the agents list.
    AtStartOrListChange,
}

impl RecordReread {
    /// What happens next while dux cannot read its record of an agent's worktree.
    fn next(self) -> &'static str {
        match self {
            Self::AtBranchCheck => {
                "; it reads it again at the next branch check and at the next start, and dux.log \
                 says why."
            }
            Self::AtStartOrListChange => {
                "; it reads it again at the next start or the next change to the agents list, \
                 and dux.log says why."
            }
        }
    }
}

/// The refusal of `doing` ("stage the file", "push") in agent `agent_name`'s working copy at
/// `folder` while dux could not read its record of that agent's worktree: it cannot confirm
/// the folder is its own, so it writes nothing there until it can, and reads it at `reread`.
pub(crate) fn records_unread_write_refusal(
    agent_name: &str,
    doing: Prose,
    folder: &Path,
    reread: RecordReread,
) -> Prose {
    Prose::new()
        .text("dux did not ")
        .then(doing)
        .text(" for agent ")
        .quoted(agent_name)
        .text(
            " because it could not read its record of this agent's worktree, so it cannot \
               confirm the folder at ",
        )
        .name(shorten_home(folder))
        .text(" is the one it made")
        .text(reread.next())
}

/// Why nothing dux does reaches agent `agent_name`'s working copy at `folder` while dux could
/// not read its record of that agent's worktree, which it reads again at `reread`.
pub(crate) fn records_unread_prose(agent_name: &str, folder: &Path, reread: RecordReread) -> Prose {
    Prose::new()
        .text("dux leaves the working copy of agent ")
        .quoted(agent_name)
        .text(" at ")
        .name(shorten_home(folder))
        .text(" alone because it could not read its record of this agent's worktree")
        .text(reread.next())
}

/// What dux says, once, when it finds a folder it cannot confirm it made at agent `label`'s
/// working copy at `folder` while a provider or terminal of the agent runs there: dux stops
/// none of them and starts nothing new there.
pub(crate) fn replaced_while_running_text(
    label: &str,
    folder: &Path,
) -> crate::status_text::StatusText {
    crate::status_text![
        "dux found a folder at ",
        n(shorten_home(folder)),
        ", the working copy of agent ",
        q(label),
        ", that it cannot confirm is the one it made. Programs already running in that folder \
         keep running, and dux will start nothing new there; stop them yourself if they should \
         not work in it, and put the folder dux made back there, or delete the agent if you no \
         longer need it."
    ]
}

/// The short label the agent row and the info panel show, where there is room
/// for a marker rather than a sentence.
pub const MISSING_WORKING_COPY_LABEL: &str = "working copy missing";

/// The one line the info panel shows on both surfaces when a MANAGED agent's
/// working copy is gone: short, because the panel already names the path.
pub const MISSING_WORKING_COPY_INFO_LINE: &str =
    "The working copy no longer exists on disk. Recreate it to get this agent running again.";

/// The line the info panel shows on both surfaces, in place of
/// [`MISSING_WORKING_COPY_INFO_LINE`], when a look found a folder dux cannot confirm it made
/// where a MANAGED agent's working copy was, whether or not a folder is there now: dux offers
/// no recreate for it.
pub const REPLACED_WORKING_COPY_INFO_LINE: &str = "dux found a folder at this working copy's \
     path that it cannot confirm is the one it made, so it will not put a working copy back \
     there. Put the folder dux made back at that path to work in it again, or delete this agent \
     if you no longer need it.";

/// The refusal of a recreate of agent `label`'s working copy at `folder`, where a look found a
/// folder dux cannot confirm it made after the worktree dux made was there.
pub(crate) fn replaced_working_copy_refusal(
    folder: &Path,
    label: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "After the working copy of agent ",
        q(label),
        " was at ",
        n(shorten_home(folder)),
        ", dux found a folder there that it cannot confirm is the one it made, so it will not \
         put a working copy back there: that folder may be someone else's. Put the folder dux \
         made back there to work in it again, or delete this agent if you no longer need it."
    ]
}

/// The same line for a STANDALONE agent, whose folder is the user's own and
/// which dux will not put back.
pub const MISSING_FOLDER_INFO_LINE: &str =
    "The folder no longer exists on disk. Restore it, or delete this agent.";

/// [`quiet_reason`] as prose segments so surfaces render paths as name chips.
pub fn quiet_reason_prose(
    status: crate::git::FolderRepoStatus,
    directory: &Path,
    kind: crate::model::AgentWorkspaceKind,
) -> Option<Prose> {
    if status.changes_panel_works() {
        return None;
    }
    Some(match (kind, status) {
        (crate::model::AgentWorkspaceKind::Managed, crate::git::FolderRepoStatus::Missing) => {
            missing_working_copy_prose(directory)
        }
        (
            crate::model::AgentWorkspaceKind::Managed,
            crate::git::FolderRepoStatus::Indeterminate,
        ) => unreachable_working_copy_prose(directory),
        (crate::model::AgentWorkspaceKind::Folder, crate::git::FolderRepoStatus::Missing) => {
            missing_folder_prose(directory)
        }
        (crate::model::AgentWorkspaceKind::External, crate::git::FolderRepoStatus::Missing) => {
            missing_external_worktree_prose(directory)
        }
        (crate::model::AgentWorkspaceKind::External, other) => {
            external_worktree_state_prose(directory, other)?
        }
        (_, other) => Prose::new().text(other.quiet_reason()),
    })
}

/// Why the changes region is quiet for one agent, or `None` when it is not: the
/// one place both surfaces and the wire ask, so a gone directory reads the same.
pub fn quiet_reason(
    status: crate::git::FolderRepoStatus,
    directory: &Path,
    kind: crate::model::AgentWorkspaceKind,
) -> Option<String> {
    quiet_reason_prose(status, directory, kind).map(|prose| prose.plain())
}

/// The provider as a sentence names it: its own word with the first letter
/// capitalized, char-safe because a provider block's name is the user's text.
fn provider_name(provider: &str) -> String {
    let mut chars = provider.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Each provider once, in the order first met, as a sentence names it.
fn distinct_names(providers: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for provider in providers {
        let name = provider_name(provider);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Several provider names as one subject, each marked as a name, with `last`
/// before the final one: "Codex, Opencode and Copilot".
fn providers_joined(names: &[String], last: &str) -> Prose {
    let mut joined = Prose::new();
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            joined.push_text(if index == names.len() - 1 { last } else { ", " });
        }
        joined.push_name(name.clone());
    }
    joined
}

/// What one tab still running in a deleted working copy does once the copy is
/// back, decided per CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunningTabFate {
    /// It follows the folder by itself, as its CLI says.
    Follows,
    /// It cannot follow the folder, and its CLI picks its conversation back up
    /// in the same directory, so stopping and starting it again continues it.
    Restartable,
    /// It cannot follow the folder, and its CLI has no way to pick a
    /// conversation back up, so restarting it would lose the conversation.
    LeftRunning,
}

impl RunningTabFate {
    /// `command` is the provider's command file name, which names the CLI whatever
    /// its `cli` setting says, and `resume` whether its configuration carries resume
    /// arguments, as every launch asks.
    pub(crate) fn of(command: &str, resume: ConversationResume) -> Self {
        if crate::known_cli::KnownCli::ALL
            .iter()
            .any(|cli| cli.follows_recreated_folder() && command.eq_ignore_ascii_case(cli.as_str()))
        {
            Self::Follows
        } else if resume == ConversationResume::Resumes {
            Self::Restartable
        } else {
            Self::LeftRunning
        }
    }
}

/// Whether a provider's CLI picks a conversation back up in the same directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationResume {
    /// Its configuration carries resume arguments, so it continues.
    Resumes,
    /// It has no way to pick a conversation back up, so it starts fresh.
    StartsFresh,
}

/// The providers of the tabs running in a deleted working copy, one entry per tab,
/// sorted by what each does once the copy is back.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct RunningTabs {
    /// The providers of the tabs that follow the folder by themselves.
    pub follows: Vec<String>,
    /// The providers of the tabs that pick their conversation back up when restarted.
    pub restartable: Vec<String>,
    /// The providers of the tabs that are left running as they are.
    pub left_running: Vec<String>,
}

impl RunningTabs {
    /// Sort one running tab of `provider`, whose command's file name is
    /// `command`, by its fate.
    pub fn push(&mut self, provider: &str, command: &str, resume: ConversationResume) {
        let provider = provider.to_string();
        match RunningTabFate::of(command, resume) {
            RunningTabFate::Follows => self.follows.push(provider),
            RunningTabFate::Restartable => self.restartable.push(provider),
            RunningTabFate::LeftRunning => self.left_running.push(provider),
        }
    }

    /// Whether no tab is running there.
    pub fn is_empty(&self) -> bool {
        self.follows.is_empty() && self.restartable.is_empty() && self.left_running.is_empty()
    }
}

/// Sentences joined with one space.
fn sentences(parts: impl IntoIterator<Item = Prose>) -> Prose {
    let mut joined = Prose::new();
    for part in parts.into_iter().filter(|part| !part.is_empty()) {
        if !joined.is_empty() {
            joined.push_text(" ");
        }
        joined = joined.then(part);
    }
    joined
}

/// What the tabs still running in the deleted directory do once the working copy is
/// back, in the sentences the confirmation and the final both say.
pub fn recreate_running_tab_clause(tabs: &RunningTabs) -> String {
    recreate_running_tab_prose(tabs).plain()
}

/// [`recreate_running_tab_clause`] with each provider marked as a name.
fn recreate_running_tab_prose(tabs: &RunningTabs) -> Prose {
    let follows = (!tabs.follows.is_empty()).then(|| {
        Prose::new()
            .text("A running ")
            .then(providers_joined(&distinct_names(&tabs.follows), " or "))
            .text(" tab keeps working in the recreated copy by itself.")
    });
    let restartable = (!tabs.restartable.is_empty()).then(|| {
        Prose::new()
            .text("A running ")
            .then(providers_joined(&distinct_names(&tabs.restartable), " or "))
            .text(
                " tab cannot follow the folder by itself; restarting it continues its \
                 conversation in the recreated copy.",
            )
    });
    let left_running =
        (!tabs.left_running.is_empty()).then(|| left_running_prose(&tabs.left_running));
    sentences([follows, restartable, left_running].into_iter().flatten())
}

/// A running tab whose CLI cannot pick a conversation back up is never
/// restarted: the sentence says so, and what to do instead.
fn left_running_prose(providers: &[String]) -> Prose {
    Prose::new()
        .text("A running ")
        .then(providers_joined(&distinct_names(providers), " or "))
        .text(
            " tab is left running, because restarting it would lose its conversation; if it \
             cannot follow the folder, stop it and start it again yourself.",
        )
}

/// The label of the confirmation's restart checkbox, naming the providers of the
/// tabs it restarts, plural by tab count and each provider named once.
pub fn recreate_restart_checkbox_prose(restartable: &[String]) -> Prose {
    let tail = if restartable.len() == 1 {
        " tab so it continues in the new copy"
    } else {
        " tabs so they continue in the new copy"
    };
    Prose::new()
        .text("Restart the ")
        .then(providers_joined(&distinct_names(restartable), " and "))
        .text(tail)
}

/// What recreating the working copy costs, said plainly in the confirmation: the
/// old directory's uncommitted work is gone, and the conversation may survive.
pub fn recreate_confirm_body(
    worktree: &Path,
    branch_name: &str,
    source_branch: &str,
    conversation: ConversationResume,
    running: &RunningTabs,
) -> String {
    recreate_confirm_prose(worktree, branch_name, source_branch, conversation, running).plain()
}

/// [`recreate_confirm_body`] as prose, with the path, branch and providers marked
/// so each surface draws them as chips.
pub fn recreate_confirm_prose(
    worktree: &Path,
    branch_name: &str,
    source_branch: &str,
    conversation: ConversationResume,
    running: &RunningTabs,
) -> Prose {
    let conversation = if conversation == ConversationResume::Resumes {
        "The conversation may resume, because the agent's CLI keys its history by directory path \
         and dux recreates the working copy at the same path."
    } else {
        "The conversation will not resume: this agent's CLI has no way to pick a conversation \
         back up, so it starts fresh wherever it runs."
    };
    Prose::new()
        .text("Recreate the working copy for this agent at ")
        .name(shorten_home(worktree))
        .text("?\n\nIf branch ")
        .quoted(branch_name)
        .text(
            " still exists locally, dux checks it out there again. If it is gone locally but \
             still on the remote, dux creates it again from ",
        )
        .quoted(format!("origin/{branch_name}"))
        .text(
            ", holding everything that had been pushed. If it is gone everywhere, dux creates \
             it again from ",
        )
        .quoted(source_branch)
        .text(
            ", and the commits that branch held are not coming back.\n\nAny code changes that \
             were in the old directory are gone either way: this puts the directory back, not \
             its contents. ",
        )
        .text(conversation)
        .text("\n\n")
        .then(recreate_running_tab_prose(running))
        .text(
            " A terminal still open in the old directory keeps working in a directory that is \
             gone; close it and open one in the recreated copy.",
        )
}

/// The busy sentence while the recreate runs.
pub(crate) fn recreate_busy_message(agent_label: &str) -> crate::status_text::StatusText {
    crate::status_text![
        "Recreating the working copy for agent ",
        q(agent_label),
        "..."
    ]
}

/// What dux did to the tabs it was asked to restart after a recreate, one entry
/// per tab, each the provider the tab started again with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabRestartReport {
    /// Started again, picking its conversation back up.
    pub continued: Vec<String>,
    /// Started again fresh: another tab of the same CLI got the conversation back, and a CLI
    /// whose conversations dux does not keep per tab allows one.
    pub fresh: Vec<String>,
    /// Started again with a new conversation: the tab had none of its own holding a message,
    /// for a CLI whose conversations dux keeps per tab.
    pub started_new: Vec<String>,
    /// Not started again: closed, already running again, or refused when its
    /// start went.
    pub(crate) not_restarted: Vec<String>,
    /// Not started again, because its conversation is open in another tab, or
    /// continuing would pick another tab's; the tab's card says which.
    pub(crate) blocked: Vec<String>,
    /// Not started again, because somebody stopped or closed the tab, or
    /// stopped its agent, before it was running again.
    pub stopped: Vec<String>,
    /// Started again to pick its conversation back up, which did not take, so
    /// it was started again with a fresh conversation.
    pub(crate) fell_back: Vec<String>,
    /// Started again to pick its conversation back up, and exited right away
    /// after saying something, which its tab shows.
    pub ended: Vec<String>,
    /// Started again, but the launch failed: the provider and why.
    pub failed: Vec<(String, String)>,
    /// Restartable tabs that came up while the copy was being recreated, after
    /// the restart was asked for, and so were left running.
    pub(crate) came_up_later: Vec<String>,
    /// Tabs the restart was asked for whose process exited while the copy was
    /// being recreated, so there was nothing left to restart.
    pub(crate) exited_during_checkout: Vec<String>,
    /// The wait the old processes were given, when any of them outlasted it and
    /// was force-closed.
    pub(crate) forced_after_seconds: Option<u64>,
    /// The agent was deleted while its tabs shut down, so nothing started.
    pub(crate) agent_deleted: bool,
}

impl TabRestartReport {
    /// Whether a tab dux was asked to restart is not running now for a reason
    /// the user has to act on.
    pub fn needs_attention(&self) -> bool {
        !self.failed.is_empty() || !self.ended.is_empty() || !self.blocked.is_empty()
    }
}

/// Why a launch of a tab is refused while a working-copy recreate waits to
/// start it again.
pub(crate) fn restart_pending_launch_refusal(
    agent_label: &str,
    provider: &str,
) -> crate::status_text::StatusText {
    the_tabs("The ", &[provider.to_string()])
        .text(" of agent ")
        .quoted(agent_label)
        .text(
            " is being restarted after its working copy was recreated; it starts again by \
             itself once its old process has exited.",
        )
        .into()
}

/// The final of a recreate whose agent was deleted while its tabs were
/// shutting down to be restarted.
pub(crate) fn recreate_agent_deleted_message(agent_label: &str) -> crate::status_text::StatusText {
    crate::status_text![
        "Agent ",
        q(agent_label),
        " was deleted while dux was restarting its tabs in its recreated working copy, so \
         none of them was started again."
    ]
}

/// The spinner while dux waits for the tabs it is restarting to shut down.
pub(crate) fn recreate_restart_busy_message(
    agent_label: &str,
    restartable: &[String],
) -> crate::status_text::StatusText {
    let tail = if restartable.len() == 1 {
        " tab so it continues in the recreated copy…"
    } else {
        " tabs so they continue in the recreated copy…"
    };
    Prose::new()
        .text("Recreated the working copy for agent ")
        .quoted(agent_label)
        .text("; restarting its ")
        .then(providers_joined(&distinct_names(restartable), " and "))
        .text(tail)
        .into()
}

/// "the Codex tab" / "the Codex and Opencode tabs", for the restart report,
/// after `lead`.
fn the_tabs(lead: &str, providers: &[String]) -> Prose {
    Prose::new()
        .text(lead)
        .then(providers_joined(&distinct_names(providers), " and "))
        .text(if providers.len() == 1 {
            " tab"
        } else {
            " tabs"
        })
}

/// The restart half of the final: what happened to every tab dux restarted, in
/// words, beside the sentences about the tabs it left alone.
fn restart_report_prose(live: &RunningTabs, report: &TabRestartReport) -> Prose {
    let failed = report.failed.iter().map(|(provider, error)| {
        the_tabs("dux could not start the ", std::slice::from_ref(provider)).text(format!(
            " again: {}. Start it yourself once that is fixed.",
            error.trim_end_matches('.')
        ))
    });
    sentences(
        restarted_sentences(live, report)
            .into_iter()
            .flatten()
            .chain(failed)
            .chain(unrestarted_sentences(live, report).into_iter().flatten()),
    )
}

/// The sentences about the tabs that follow the folder or were restarted, in the
/// order the final reads them.
fn restarted_sentences(live: &RunningTabs, report: &TabRestartReport) -> [Option<Prose>; 6] {
    let one = |tabs: &[String]| tabs.len() == 1;
    let follows = (!live.follows.is_empty()).then(|| {
        recreate_running_tab_prose(&RunningTabs {
            follows: live.follows.clone(),
            ..RunningTabs::default()
        })
    });
    let continued = (!report.continued.is_empty()).then(|| {
        the_tabs("Restarted the ", &report.continued).text(if one(&report.continued) {
            ", which continues its conversation in the recreated copy."
        } else {
            ", which continue their conversations in the recreated copy."
        })
    });
    let fresh = (!report.fresh.is_empty()).then(|| {
        the_tabs("The ", &report.fresh).text(if one(&report.fresh) {
            " started a fresh conversation instead, because only one tab per CLI can pick \
                 its conversation back up."
        } else {
            " started fresh conversations instead, because only one tab per CLI can pick \
                 its conversation back up."
        })
    });
    let started_new = (!report.started_new.is_empty()).then(|| {
        the_tabs("The ", &report.started_new).text(if one(&report.started_new) {
            " started a new conversation, because it had no conversation with a message in it \
             to pick back up."
        } else {
            " started new conversations, because none of them had a conversation with a \
             message in it to pick back up."
        })
    });
    let fell_back = (!report.fell_back.is_empty()).then(|| {
        the_tabs("The ", &report.fell_back).text(if one(&report.fell_back) {
            " could not pick its conversation back up, so dux started it with a fresh \
             conversation."
        } else {
            " could not pick their conversations back up, so dux started them with fresh \
             conversations."
        })
    });
    let ended = (!report.ended.is_empty()).then(|| {
        the_tabs("The ", &report.ended).text(if one(&report.ended) {
            " started again but exited right away; its tab shows what it said."
        } else {
            " started again but exited right away; their tabs show what they said."
        })
    });
    [follows, continued, fresh, started_new, fell_back, ended]
}

/// The sentences about the tabs dux did not restart, and how the restart went, in
/// the order the final reads them.
fn unrestarted_sentences(live: &RunningTabs, report: &TabRestartReport) -> [Option<Prose>; 7] {
    let one = |tabs: &[String]| tabs.len() == 1;
    let not_restarted = (!report.not_restarted.is_empty()).then(|| {
        the_tabs("dux did not restart the ", &report.not_restarted).text(
            ", because the tab or its agent changed before it could start again; start it \
             yourself if you still want it running.",
        )
    });
    let blocked = (!report.blocked.is_empty()).then(|| {
        the_tabs("dux did not restart the ", &report.blocked).text(if one(&report.blocked) {
            ", because its conversation is open in another tab, or continuing it would pick \
             another tab's; its tab says which and how to go on."
        } else {
            ", because their conversations are open in other tabs, or continuing them would \
             pick other tabs'; each tab says which and how to go on."
        })
    });
    let stopped = (!report.stopped.is_empty()).then(|| {
        the_tabs("dux did not restart the ", &report.stopped).text(if one(&report.stopped) {
            ", because it was stopped before it was running again."
        } else {
            ", because they were stopped before they were running again."
        })
    });
    let came_up_later = (!report.came_up_later.is_empty()).then(|| {
        let one = one(&report.came_up_later);
        the_tabs("The ", &report.came_up_later).text(if one {
            " that started while the copy was being recreated was left running, because it \
             started after the restart was asked for; restart it yourself to continue its \
             conversation in the recreated copy."
        } else {
            " that started while the copy was being recreated were left running, because they \
             started after the restart was asked for; restart them yourself to continue their \
             conversations in the recreated copy."
        })
    });
    let exited = (!report.exited_during_checkout.is_empty()).then(|| {
        the_tabs("The ", &report.exited_during_checkout).text(
            if one(&report.exited_during_checkout) {
                " stopped while the copy was being recreated, so dux did not restart it; start \
                 it again to continue its conversation in the recreated copy."
            } else {
                " stopped while the copy was being recreated, so dux did not restart them; \
                 start them again to continue their conversations in the recreated copy."
            },
        )
    });
    let forced = report.forced_after_seconds.map(|seconds| {
        Prose::new().text(format!(
            "An old process did not exit within {seconds} seconds and was force-closed first."
        ))
    });
    let left_running =
        (!live.left_running.is_empty()).then(|| left_running_prose(&live.left_running));
    [
        stopped,
        not_restarted,
        blocked,
        exited,
        came_up_later,
        forced,
        left_running,
    ]
}

/// The success sentence, naming the path and what actually happened to the branch.
pub(crate) fn recreate_success_message(
    agent_label: &str,
    worktree: &Path,
    branch_name: &str,
    outcome: &RecreatedBranch,
    live: &RunningTabs,
    restart: Option<&TabRestartReport>,
) -> crate::status_text::StatusText {
    let branch_outcome = match outcome {
        RecreatedBranch::RecreatedFrom(source) => crate::status_text![
            "branch ",
            q(branch_name),
            " was recreated from ",
            q(source),
            ", so it holds none of the \
             commits it held before"
        ],
        RecreatedBranch::RecreatedFromRemote(remote) => crate::status_text![
            "branch ",
            q(branch_name),
            " was gone locally and was recreated from ",
            q(remote),
            ", so it \
             holds what had been pushed there and nothing committed after that"
        ],
        RecreatedBranch::CheckedOut => {
            crate::status_text!["branch ", q(branch_name), " was checked out again"]
        }
    };
    let tail: crate::status_text::StatusText = match restart {
        Some(report) => restart_report_prose(live, report).into(),
        None if live.is_empty() => {
            "Its tabs stay dormant; start one when you want the agent running there.".into()
        }
        None => recreate_running_tab_prose(live).into(),
    };
    crate::status_text![
        "Recreated the working copy for agent ",
        q(agent_label),
        " at ",
        n(shorten_home(worktree)),
        ": ",
        branch_outcome,
        ". ",
        tail
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command a recreate's refusal names to clear git's registration of one worktree is
    /// safe to paste for a path with a space in it.
    #[test]
    fn the_command_to_clear_a_registration_is_quoted_for_a_shell() {
        let said = registered_elsewhere_refusal(Path::new("/work/my trees/feat"), Some("feat"))
            .message()
            .to_string();

        assert!(
            said.contains("git worktree remove '/work/my trees/feat'"),
            "{said}"
        );
    }

    /// Running tabs as the engine sorts them: each `(provider, resumes)` pair is
    /// one tab, `resumes` being whether its provider has resume arguments.
    fn running(tabs: &[(&str, bool)]) -> RunningTabs {
        let mut running = RunningTabs::default();
        for (provider, resumes) in tabs {
            running.push(
                provider,
                provider,
                if *resumes {
                    crate::working_copy::ConversationResume::Resumes
                } else {
                    crate::working_copy::ConversationResume::StartsFresh
                },
            );
        }
        running
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values
            .iter()
            .map(std::string::ToString::to_string)
            .collect()
    }

    /// A branch name can come from a pull request somebody else opened; an
    /// override inside it must not reorder the confirm's own words.
    #[test]
    fn the_recreate_confirm_draws_a_crafted_branch_without_bidi_controls() {
        let prose = recreate_confirm_prose(
            Path::new("/tmp/wt"),
            "feat\u{202E}txt.exe",
            "main",
            crate::working_copy::ConversationResume::Resumes,
            &running(&[("claude", true)]),
        );
        let plain = prose.plain();
        assert!(
            !plain.chars().any(crate::bidi::is_bidi_control),
            "{plain:?}"
        );
        assert!(plain.contains("\"feattxt.exe\""), "{plain}");
        assert!(plain.contains("\"origin/feattxt.exe\""), "{plain}");
    }

    #[test]
    fn the_missing_reason_names_the_path_and_never_says_busy() {
        let reason = missing_working_copy_reason(Path::new("/tmp/worktrees/p/v0"));
        assert!(reason.contains("/tmp/worktrees/p/v0"), "{reason}");
        assert!(!reason.to_lowercase().contains("busy"), "{reason}");
        assert!(reason.contains("recreated"), "{reason}");
    }

    #[test]
    fn the_folder_reason_points_at_the_user_rather_than_a_button() {
        let reason = missing_folder_prose(Path::new("/tmp/mine")).plain();
        assert!(reason.contains("/tmp/mine"), "{reason}");
        assert!(reason.contains("Restore the folder"), "{reason}");
        assert!(!reason.to_lowercase().contains("busy"), "{reason}");
    }

    #[test]
    fn the_quiet_reason_picks_the_remedy_from_the_kind() {
        use crate::git::FolderRepoStatus;
        let managed = quiet_reason(
            FolderRepoStatus::Missing,
            Path::new("/tmp/wt"),
            crate::model::AgentWorkspaceKind::Managed,
        )
        .expect("a missing working copy is quiet");
        assert!(managed.contains("recreated"), "{managed}");
        let folder = quiet_reason(
            FolderRepoStatus::Missing,
            Path::new("/tmp/mine"),
            crate::model::AgentWorkspaceKind::Folder,
        )
        .expect("a missing folder is quiet");
        assert!(folder.contains("Restore the folder"), "{folder}");
        assert_eq!(
            quiet_reason(
                FolderRepoStatus::WorkingRepo,
                Path::new("/tmp/wt"),
                crate::model::AgentWorkspaceKind::Managed
            ),
            None,
            "a working repository is not quiet"
        );
        let no_repo = quiet_reason(
            FolderRepoStatus::NoRepo,
            Path::new("/tmp/mine"),
            crate::model::AgentWorkspaceKind::Folder,
        )
        .expect("a plain folder is quiet");
        assert_eq!(no_repo, FolderRepoStatus::NoRepo.quiet_reason());
    }

    /// Pinned verbatim against `lib/recreateWorkingCopy.ts`, which carries the
    /// twin assertion, so a wording change fails on the side that changed.
    #[test]
    fn the_confirm_reads_the_same_on_both_surfaces() {
        assert_eq!(
            recreate_confirm_body(
                Path::new("/worktrees/repo/feat"),
                "feat",
                "main",
                crate::working_copy::ConversationResume::Resumes,
                &running(&[("claude", true)])
            ),
            "Recreate the working copy for this agent at /worktrees/repo/feat?\n\n\
             If branch \"feat\" still exists locally, dux checks it out there again. If it is \
             gone locally but still on the remote, dux creates it again from \"origin/feat\", \
             holding everything that had been pushed. If it is gone everywhere, dux creates it \
             again from \"main\", and the commits that branch held are not coming \
             back.\n\nAny code changes that were in the old directory are gone either way: this \
             puts the directory back, not its contents. The conversation may resume, because the \
             agent's CLI keys its history by directory path and dux recreates the working copy at \
             the same path.\n\nA running Claude tab keeps working in the recreated copy by \
             itself. A terminal still open in the old directory keeps working \
             in a directory that is gone; close it and open one in the recreated copy."
        );
    }

    /// Each CLI is sorted by what it does with the recreated folder: Claude
    /// follows it, a CLI that can resume is restartable, and one that cannot is
    /// left running, whatever its name, a custom provider included.
    #[test]
    fn a_running_tab_is_sorted_by_its_cli() {
        assert_eq!(
            RunningTabFate::of("grok", crate::working_copy::ConversationResume::Resumes),
            RunningTabFate::Follows
        );
        assert_eq!(
            RunningTabFate::of("claude", crate::working_copy::ConversationResume::Resumes),
            RunningTabFate::Follows
        );
        assert_eq!(
            RunningTabFate::of(
                "Claude",
                crate::working_copy::ConversationResume::StartsFresh
            ),
            RunningTabFate::Follows
        );
        assert_eq!(
            RunningTabFate::of("codex", crate::working_copy::ConversationResume::Resumes),
            RunningTabFate::Restartable
        );
        assert_eq!(
            RunningTabFate::of("opencode", crate::working_copy::ConversationResume::Resumes),
            RunningTabFate::Restartable
        );
        assert_eq!(
            RunningTabFate::of(
                "copilot",
                crate::working_copy::ConversationResume::StartsFresh
            ),
            RunningTabFate::LeftRunning
        );
        assert_eq!(
            RunningTabFate::of("my-cli", crate::working_copy::ConversationResume::Resumes),
            RunningTabFate::Restartable
        );
        assert_eq!(
            RunningTabFate::of(
                "my-cli",
                crate::working_copy::ConversationResume::StartsFresh
            ),
            RunningTabFate::LeftRunning
        );
    }

    /// The running-tab paragraph is the measured truth per CLI, one sentence per
    /// fate: Claude follows the folder on its own, a CLI that can resume
    /// continues once restarted, and one that cannot is left running with what
    /// to do about it.
    #[test]
    fn the_clause_says_what_each_running_tab_does() {
        let clause = |tabs: &[(&str, bool)]| recreate_running_tab_clause(&running(tabs));
        assert_eq!(
            clause(&[("claude", true)]),
            "A running Claude tab keeps working in the recreated copy by itself."
        );
        assert_eq!(
            clause(&[("codex", true)]),
            "A running Codex tab cannot follow the folder by itself; restarting it continues its \
             conversation in the recreated copy."
        );
        assert_eq!(
            clause(&[("codex", true), ("opencode", true), ("codex", true)]),
            "A running Codex or Opencode tab cannot follow the folder by itself; restarting it \
             continues its conversation in the recreated copy."
        );
        assert_eq!(
            clause(&[("copilot", false)]),
            "A running Copilot tab is left running, because restarting it would lose its \
             conversation; if it cannot follow the folder, stop it and start it again yourself."
        );
        assert_eq!(
            clause(&[("claude", true), ("codex", true), ("copilot", false)]),
            "A running Claude tab keeps working in the recreated copy by itself. A running Codex \
             tab cannot follow the folder by itself; restarting it continues its conversation in \
             the recreated copy. A running Copilot tab is left running, because restarting it \
             would lose its conversation; if it cannot follow the folder, stop it and start it \
             again yourself."
        );
    }

    /// The checkbox names every provider it restarts once, and reads plural by
    /// tab count, so two tabs of one CLI are "the Codex tabs".
    #[test]
    fn the_restart_checkbox_names_the_providers_it_restarts() {
        let label = |providers: &[&str]| recreate_restart_checkbox_prose(&strings(providers));
        assert_eq!(
            label(&["codex"]).plain(),
            "Restart the Codex tab so it continues in the new copy"
        );
        assert_eq!(
            label(&["codex", "opencode"]).plain(),
            "Restart the Codex and Opencode tabs so they continue in the new copy"
        );
        assert_eq!(
            label(&["codex", "codex"]).plain(),
            "Restart the Codex tabs so they continue in the new copy"
        );
        let two = label(&["codex", "opencode"]);
        let names: Vec<&str> = two
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(names, vec!["Codex", "Opencode"], "the names are chips");
    }

    #[test]
    fn the_confirm_says_the_changes_are_gone_on_both_branch_outcomes() {
        let body = recreate_confirm_body(
            Path::new("/tmp/wt"),
            "feat",
            "main",
            crate::working_copy::ConversationResume::Resumes,
            &running(&[("claude", true)]),
        );
        assert!(body.contains("checks it out there again"), "{body}");
        assert!(body.contains("from \"origin/feat\""), "{body}");
        assert!(body.contains("from \"main\""), "{body}");
        assert!(body.contains("not coming back"), "{body}");
        assert!(body.contains("are gone either way"), "{body}");
        assert!(body.contains("same path"), "{body}");
        assert!(body.contains("A running Claude tab"), "{body}");

        // A provider that keeps no directory-scoped history is told so rather
        // than promised a resume the same path cannot buy it.
        let no_resume = recreate_confirm_body(
            Path::new("/tmp/wt"),
            "feat",
            "main",
            crate::working_copy::ConversationResume::StartsFresh,
            &running(&[("copilot", false)]),
        );
        assert!(no_resume.contains("will not resume"), "{no_resume}");
        assert!(!no_resume.contains("may resume"), "{no_resume}");
        assert!(no_resume.contains("are gone either way"), "{no_resume}");
    }

    /// The branch is still in the repository: the working copy comes back at the
    /// SAME path, which is what lets the CLI find its conversation again.
    #[test]
    fn a_surviving_branch_is_checked_out_again_at_the_same_path() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        let outcome = recreate_working_copy(
            repo.path(),
            &worktree,
            "feat",
            "main",
            &owner_for_tests("feat"),
        )
        .expect("the branch is still there");
        assert_eq!(outcome, RecreatedBranch::CheckedOut);
        assert!(worktree.join("seed.txt").exists(), "the checkout landed");
        assert!(
            worktree.join("on-the-branch.txt").exists(),
            "and it is the agent's branch, with its commits"
        );
    }

    /// The agent deleted its branch as well. The working copy still comes back,
    /// from the project's source branch, and the answer says so rather than
    /// implying the commits survived.
    #[test]
    fn a_deleted_branch_is_minted_again_from_the_source_branch() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        crate::git::forget_missing_worktree_registration(repo.path(), &worktree)
            .expect("forget the registration so the branch can be deleted");
        run_git(repo.path(), &["branch", "-D", "feat"]);

        let outcome = recreate_working_copy(
            repo.path(),
            &worktree,
            "feat",
            "main",
            &owner_for_tests("feat"),
        )
        .expect("the source branch is there");
        assert_eq!(outcome, RecreatedBranch::RecreatedFrom("main".to_string()));
        assert!(worktree.join("seed.txt").exists());
        assert!(
            !worktree.join("on-the-branch.txt").exists(),
            "a branch minted from main holds none of the agent's commits"
        );
    }

    /// The prune is targeted. Measured on git 2.55:
    /// `git worktree prune` removes EVERY registration whose directory is
    /// unreachable at that instant, so recreating one agent's working copy while
    /// a sibling's directory was merely renamed away would sever the sibling
    /// permanently, and moving its directory back would leave `git status` in it
    /// answering "not a git repository".
    #[test]
    fn recreating_one_working_copy_leaves_a_sibling_on_an_unreachable_path_alone() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        let sibling = repo.path().join("wt").join("v1");
        crate::git::add_worktree_new_branch_at(repo.path(), &sibling, "other", Some("main"))
            .expect("the sibling agent's working copy");
        let stashed = repo.path().join("wt").join("v1-unreachable");
        std::fs::rename(&sibling, &stashed).expect("the sibling's mount goes away");

        recreate_working_copy(
            repo.path(),
            &worktree,
            "feat",
            "main",
            &owner_for_tests("feat"),
        )
        .expect("the recreate runs");

        std::fs::rename(&stashed, &sibling).expect("the sibling's mount comes back");
        let listed = crate::git::test_support::git_command()
            .args(["-C", &repo.path().to_string_lossy(), "worktree", "list"])
            .output()
            .expect("git runs");
        let listing = String::from_utf8_lossy(&listed.stdout);
        assert!(
            listing.contains("[other]"),
            "the sibling's registration survived: {listing}"
        );
        let status = crate::git::test_support::git_command()
            .args(["-C", &sibling.to_string_lossy(), "status", "--porcelain=v1"])
            .output()
            .expect("git runs");
        assert!(
            status.status.success(),
            "and its directory still works: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    /// A branch that survives only as a remote-tracking ref is NOT checked out:
    /// `branch_exists` answers Some for one, and taking the checkout arm would
    /// leave the agent on a detached HEAD rather than on its branch. It gets its
    /// own arm, because the commits it pushed are recoverable and starting again
    /// from the source branch would throw them away silently.
    #[test]
    fn a_branch_that_survives_only_on_the_remote_is_recreated_from_the_remote() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        // Give the repository an origin pointing at itself, so the agent's
        // branch has somewhere to have been pushed, then delete it locally.
        run_git(
            repo.path(),
            &["remote", "add", "origin", &repo.path().to_string_lossy()],
        );
        run_git(repo.path(), &["fetch", "-q", "origin"]);
        crate::git::forget_missing_worktree_registration(repo.path(), &worktree)
            .expect("forget the registration");
        run_git(repo.path(), &["branch", "-D", "--", "feat"]);
        assert_eq!(
            crate::git::branch_exists(repo.path(), "feat"),
            Some(crate::git::BranchLocation::Remote),
            "precondition: the branch is gone locally and still on the remote"
        );

        let outcome = recreate_working_copy(
            repo.path(),
            &worktree,
            "feat",
            "main",
            &owner_for_tests("feat"),
        )
        .expect("the remote-tracking ref is there");
        assert_eq!(
            outcome,
            RecreatedBranch::RecreatedFromRemote("origin/feat".to_string())
        );
        assert!(
            worktree.join("on-the-branch.txt").exists(),
            "the pushed commits came back"
        );
        let head = crate::git::test_support::git_command()
            .args([
                "-C",
                &worktree.to_string_lossy(),
                "symbolic-ref",
                "--quiet",
                "--short",
                "HEAD",
            ])
            .output()
            .expect("git runs");
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "feat",
            "and the agent is on its branch, not a detached HEAD"
        );
    }

    /// Something already occupies the path. dux is putting a directory back, and
    /// a directory that is already there is somebody's.
    #[test]
    fn an_occupied_path_is_refused_rather_than_overwritten() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        std::fs::create_dir_all(&worktree).expect("occupy the path");
        std::fs::write(worktree.join("mine.txt"), "do not touch").expect("write");

        let err = recreate_working_copy(
            repo.path(),
            &worktree,
            "feat",
            "main",
            &owner_for_tests("feat"),
        )
        .expect_err("an occupied path is refused");
        let message = format!("{err:#}");
        assert!(message.contains("already exists"), "{message}");
        assert_eq!(
            std::fs::read_to_string(worktree.join("mine.txt")).expect("still there"),
            "do not touch"
        );
    }

    /// A stat dux could not get an answer to must not be treated as a deletion:
    /// checking a branch out over a working copy that is merely unreachable is
    /// exactly the loss this refusal exists to prevent.
    #[test]
    fn an_unreadable_path_is_refused_rather_than_checked_out_over() {
        use std::os::unix::fs::PermissionsExt;

        let (repo, _worktree) = repo_with_a_deleted_worktree();
        let locked = repo.path().join("locked");
        std::fs::create_dir_all(locked.join("inner")).expect("inner");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("lock");
        let result = recreate_working_copy(
            repo.path(),
            &locked.join("inner"),
            "feat",
            "main",
            &owner_for_tests("feat"),
        );
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlock");

        let err = result.expect_err("a path dux cannot read is refused");
        let message = format!("{err:#}");
        assert!(message.contains("could not read"), "{message}");
        assert!(message.contains("mounted"), "{message}");
    }

    /// The hedged sentence belongs to the managed kind too: a standalone folder
    /// dux could not stat keeps git's own wording, which is about consulting
    /// git, while a managed working copy never asked git anything.
    #[test]
    fn an_unreachable_directory_gets_the_hedged_sentence_for_its_kind() {
        use crate::git::FolderRepoStatus;
        let managed = quiet_reason(
            FolderRepoStatus::Indeterminate,
            Path::new("/mnt/wt"),
            crate::model::AgentWorkspaceKind::Managed,
        )
        .expect("an unreachable working copy is quiet");
        assert!(managed.contains("/mnt/wt"), "{managed}");
        assert!(managed.contains("mounted"), "{managed}");
        assert!(!managed.contains("no longer exists"), "{managed}");

        let folder = quiet_reason(
            FolderRepoStatus::Indeterminate,
            Path::new("/mnt/mine"),
            crate::model::AgentWorkspaceKind::Folder,
        )
        .expect("an unreachable folder is quiet");
        assert_eq!(folder, FolderRepoStatus::Indeterminate.quiet_reason());
    }

    fn run_git(repo: &Path, args: &[&str]) {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(repo)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repository with a worktree whose directory has been deleted from under
    /// it, exactly as an agent that merges its branch and removes its own
    /// worktree leaves things.
    fn repo_with_a_deleted_worktree() -> (tempfile::TempDir, std::path::PathBuf) {
        let repo = tempfile::tempdir().expect("repo");
        run_git(repo.path(), &["init", "-q", "-b", "main", "."]);
        run_git(repo.path(), &["config", "user.email", "dux@example.com"]);
        run_git(repo.path(), &["config", "user.name", "dux"]);
        std::fs::write(repo.path().join("seed.txt"), "seed").expect("seed");
        run_git(repo.path(), &["add", "seed.txt"]);
        run_git(repo.path(), &["commit", "-qm", "seed"]);

        let worktree = repo.path().join("wt").join("v0");
        std::fs::create_dir_all(worktree.parent().expect("parent")).expect("worktrees root");
        crate::git::add_worktree_new_branch_at(repo.path(), &worktree, "feat", Some("main"))
            .expect("the agent's working copy");
        std::fs::write(worktree.join("on-the-branch.txt"), "work").expect("work");
        run_git(&worktree, &["add", "on-the-branch.txt"]);
        run_git(&worktree, &["commit", "-qm", "work"]);
        std::fs::remove_dir_all(&worktree).expect("the agent deletes its own working copy");
        (repo, worktree)
    }

    #[test]
    fn the_success_message_names_the_path_and_the_branch_outcome() {
        let checked_out = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::CheckedOut,
            &RunningTabs::default(),
            None,
        );
        assert!(checked_out.contains("/tmp/wt"), "{checked_out}");
        assert!(checked_out.contains("checked out again"), "{checked_out}");
        assert!(checked_out.contains("dormant"), "{checked_out}");
        let minted = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::RecreatedFrom("main".to_string()),
            &RunningTabs::default(),
            None,
        );
        assert!(minted.contains("recreated from \"main\""), "{minted}");
        assert!(minted.contains("none of the"), "{minted}");
        // The remote arm must not read like either of the other two: the pushed
        // commits are back, and only what was never pushed is gone.
        let from_remote = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::RecreatedFromRemote("origin/feat".to_string()),
            &RunningTabs::default(),
            None,
        );
        assert!(
            from_remote.contains("recreated from \"origin/feat\""),
            "{from_remote}"
        );
        assert!(
            from_remote.contains("what had been pushed"),
            "{from_remote}"
        );
        assert!(!from_remote.contains("none of the"), "{from_remote}");
    }

    /// With something running at recreate time the final says what that tab does
    /// next, per provider; with nothing running it says the tabs are dormant,
    /// which is the older sentence and still the true one.
    #[test]
    fn the_success_message_answers_for_a_tab_that_was_running() {
        let claude = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::CheckedOut,
            &running(&[("claude", true)]),
            None,
        );
        assert!(
            claude.ends_with(
                "branch \"feat\" was checked out again. A running Claude tab keeps working in the \
                 recreated copy by itself."
            ),
            "{claude}"
        );
        assert!(!claude.contains("dormant"), "{claude}");

        let codex = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::CheckedOut,
            &running(&[("codex", true)]),
            None,
        );
        assert!(
            codex.ends_with(
                "A running Codex tab cannot follow the folder by itself; restarting it continues \
                 its conversation in the recreated copy."
            ),
            "{codex}"
        );

        let idle = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::CheckedOut,
            &RunningTabs::default(),
            None,
        );
        assert!(
            idle.ends_with(
                "Its tabs stay dormant; start one when you want the agent running \
                            there."
            ),
            "{idle}"
        );
    }

    /// After a restart the final says, in words, which tabs continued, which
    /// started fresh because a sibling of the same CLI got the conversation,
    /// which were left running, and which dux did not get to.
    #[test]
    fn the_success_message_reports_every_restarted_tab() {
        let live = running(&[
            ("claude", true),
            ("codex", true),
            ("codex", true),
            ("copilot", false),
        ]);
        let report = TabRestartReport {
            continued: strings(&["codex"]),
            fresh: strings(&["codex"]),
            not_restarted: Vec::new(),
            forced_after_seconds: None,
            ..Default::default()
        };
        let message = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::CheckedOut,
            &live,
            Some(&report),
        );
        assert!(
            message.ends_with(
                "branch \"feat\" was checked out again. A running Claude tab keeps working in the \
                 recreated copy by itself. Restarted the Codex tab, which continues its \
                 conversation in the recreated copy. The Codex tab started a fresh conversation \
                 instead, because only one tab per CLI can pick its conversation back up. A \
                 running Copilot tab is left running, because restarting it would lose its \
                 conversation; if it cannot follow the folder, stop it and start it again \
                 yourself."
            ),
            "{message}"
        );

        let rest = TabRestartReport {
            continued: strings(&["codex", "opencode"]),
            fresh: Vec::new(),
            not_restarted: strings(&["opencode"]),
            forced_after_seconds: Some(30),
            ..Default::default()
        };
        let message = recreate_success_message(
            "v0",
            Path::new("/tmp/wt"),
            "feat",
            &RecreatedBranch::CheckedOut,
            &running(&[("codex", true), ("opencode", true), ("opencode", true)]),
            Some(&rest),
        );
        assert!(
            message.ends_with(
                "Restarted the Codex and Opencode tabs, which continue their conversations in the \
                 recreated copy. dux did not restart the Opencode tab, because the tab or its \
                 agent changed before it could start again; start it yourself if you still want \
                 it running. An old process did not exit within 30 seconds and was \
                 force-closed first."
            ),
            "{message}"
        );
    }

    #[test]
    fn the_restart_busy_names_the_tabs_it_waits_for() {
        assert_eq!(
            recreate_restart_busy_message("v0", &strings(&["codex", "opencode"])),
            "Recreated the working copy for agent \"v0\"; restarting its Codex and Opencode tabs \
             so they continue in the recreated copy…"
        );
    }

    /// Whether git lists a worktree at `worktree` in `repo`.
    fn still_registered(repo: &Path, worktree: &Path) -> bool {
        crate::git::listed_worktree_at(repo, worktree)
            .expect("git lists the worktrees")
            .is_some()
    }

    /// The history entry dux keeps of `branch` in `repo`, with the identity git gives it now.
    fn recorded_entry(repo: &Path, branch: &str) -> crate::branch_history::BranchHistoryEntry {
        let mut entry = crate::branch_history::BranchHistoryEntry::born(
            branch.to_string(),
            crate::branch_history::branch_creation_entry(repo, branch).expect("its reflog"),
            None,
        );
        entry.born_here = false;
        entry
    }

    /// A branch of the agent's name that is not the one its history records, as when the
    /// person deleted it and made their own under its name, gets no recreate over git's
    /// registration of it.
    #[test]
    fn a_recorded_branch_whose_name_was_reused_is_refused() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        let recorded = recorded_entry(repo.path(), "feat");
        crate::git::forget_missing_worktree_registration(repo.path(), &worktree)
            .expect("forget the registration");
        run_git(repo.path(), &["branch", "-D", "--", "feat"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        crate::git::add_worktree_new_branch_at(repo.path(), &worktree, "feat", Some("main"))
            .expect("the person's own worktree, under the agent's branch name");
        std::fs::remove_dir_all(&worktree).expect("its folder goes");
        let owner = RecreateOwner {
            provenance: crate::model::BranchProvenance::AttachedExisting,
            birth: None,
            created_at: chrono::Utc::now(),
            recorded: Some(recorded),
        };

        let refused = recreate_working_copy(repo.path(), &worktree, "feat", "main", &owner)
            .expect_err("the recreate refuses");

        assert!(
            format!("{refused:#}").contains("cannot show"),
            "{refused:#}"
        );
        assert!(still_registered(repo.path(), &worktree));
    }

    /// A registration the person locked is never removed by a recreate, whose refusal says so.
    #[test]
    fn a_locked_registration_is_refused_and_kept() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        run_git(
            repo.path(),
            &["worktree", "lock", "--", &worktree.to_string_lossy()],
        );

        let refused = recreate_working_copy(
            repo.path(),
            &worktree,
            "feat",
            "main",
            &owner_for_tests("feat"),
        )
        .expect_err("the recreate refuses");

        assert!(format!("{refused:#}").contains("locked"), "{refused:#}");
        assert!(still_registered(repo.path(), &worktree));
        assert!(!worktree.exists());
    }

    /// A registration on the agent's branch that dux cannot show it created for the agent, which
    /// its live record says is the agent's own worktree on that branch, is the agent's: the
    /// recreate puts the working copy back.
    #[test]
    fn the_agents_own_recorded_registration_is_recreated_over() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        let owner = RecreateOwner {
            provenance: crate::model::BranchProvenance::AttachedExisting,
            birth: None,
            created_at: chrono::Utc::now(),
            recorded: Some(recorded_entry(repo.path(), "feat")),
        };

        let outcome = recreate_working_copy(repo.path(), &worktree, "feat", "main", &owner)
            .expect("the agent's own worktree is put back");

        assert_eq!(outcome, RecreatedBranch::CheckedOut);
        assert!(worktree.join("on-the-branch.txt").exists());
    }

    /// A registration on a branch dux cannot show it created for the agent, and that no live
    /// record says is the agent's, is refused with the command that clears that registration
    /// alone; run on the repository, it leaves the registration of a sibling worktree whose
    /// folder does not answer, as on a disk that is not mounted, and the recreate then puts the
    /// working copy back.
    #[test]
    fn a_registration_dux_cannot_show_is_the_agents_says_how_to_clear_it_alone() {
        let (repo, worktree) = repo_with_a_deleted_worktree();
        let sibling = repo.path().join("wt").join("unmounted");
        crate::git::add_worktree_new_branch_at(repo.path(), &sibling, "theirs", Some("main"))
            .expect("a sibling worktree");
        std::fs::remove_dir_all(&sibling).expect("its disk is not mounted");
        let owner = RecreateOwner {
            provenance: crate::model::BranchProvenance::AttachedExisting,
            birth: None,
            created_at: chrono::Utc::now(),
            recorded: None,
        };

        let refused = recreate_working_copy(repo.path(), &worktree, "feat", "main", &owner)
            .expect_err("the recreate refuses");
        let said = format!("{refused:#}");
        let command = format!(
            "git worktree remove {}",
            crate::shell_quote::single_quote(&worktree.to_string_lossy())
        );
        assert!(said.contains(&command), "{said}");
        assert!(said.contains("then recreate"), "{said}");
        assert!(still_registered(repo.path(), &worktree));
        run_git(
            repo.path(),
            &["worktree", "remove", worktree.to_str().expect("a path")],
        );

        assert!(!still_registered(repo.path(), &worktree));
        assert!(still_registered(repo.path(), &sibling));
        recreate_working_copy(repo.path(), &worktree, "feat", "main", &owner)
            .expect("the working copy is put back");
        assert!(worktree.join("on-the-branch.txt").exists());
    }
}
