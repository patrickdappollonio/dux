//! `dux projects worktrees rm` and `dux projects leftovers`: the worktree
//! manager's removals, read from its listing and sent to its routes, which
//! answer with what became of the folder and its branches.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{find_project, projects};
use crate::client::connect::Client;
use crate::client::output::{self, Listing, Row, Shape};
use crate::client::transport::{Method, Request};
use crate::client::wait::segment;
use crate::client::{CliError, Exit};
use crate::git::BranchDeletion;
use crate::worktree_manager::{BranchOutcome, removal_report};

/// What `dux projects worktrees rm` does with the worktree's branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchOnRemoval {
    /// Delete it (`--delete-branch`).
    Delete,
    /// Keep it (`--keep-branch`).
    Keep,
    /// Delete it only when dux recorded that it created it.
    IfDuxCreatedIt,
}

/// One row of the worktree manager's listing, as the removal reads it.
#[derive(Deserialize)]
struct ManagedEntry {
    worktree_path: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    dirty: bool,
    /// `unknown` when dux cannot tell whether it or the person made it.
    #[serde(default)]
    maker: Option<String>,
    /// Its uncommitted files, counted for a worktree of unknown maker.
    #[serde(default)]
    uncommitted_files: Option<u32>,
    /// `elsewhere` when this project's manager does not remove it, which `note` says why.
    #[serde(default)]
    removal: Option<String>,
    /// `gone` when its folder is gone, so its removal only unregisters it from git.
    #[serde(default)]
    folder: Option<String>,
    /// Why the manager does not remove it here, or that its folder is gone.
    #[serde(default)]
    note: Option<crate::prose::Prose>,
}

impl ManagedEntry {
    /// Whether dux cannot tell whether it or the person made the worktree.
    fn maker_unknown(&self) -> bool {
        self.maker.as_deref() == Some("unknown")
    }
}

/// One left-over folder of the worktree manager's listing.
#[derive(Clone, Deserialize, Serialize)]
struct LeftoverEntry {
    path: String,
    #[serde(default)]
    folder_present: bool,
    #[serde(default)]
    branches: Vec<String>,
    #[serde(default)]
    branch_origins: Vec<BranchOrigin>,
    #[serde(default)]
    undeletable: Vec<UndeletableBranch>,
    #[serde(default)]
    in_use: Option<String>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

/// Where one deletable branch of a left-over folder came from: `created`,
/// `attached`, `adopted`, `unknown`, or `None` when the worktree manager kept it.
#[derive(Clone, Deserialize, Serialize)]
struct BranchOrigin {
    name: String,
    #[serde(default)]
    provenance: Option<String>,
}

impl BranchOrigin {
    /// Whether dux created the branch.
    fn dux_created(&self) -> bool {
        self.provenance.as_deref() == Some("created")
    }

    /// The branch's origin, in the words of the listing's table.
    fn describe(&self) -> &'static str {
        match self.provenance.as_deref() {
            Some("created") => "created by dux",
            Some("attached") => "existed before its agent",
            Some("adopted") => "adopted with its worktree",
            Some(_) => "unknown",
            None => "not recorded",
        }
    }

    /// What the question says of a branch dux did not create, or `None` for
    /// one it did.
    fn not_created_by_dux(&self) -> Option<&'static str> {
        match self.provenance.as_deref() {
            Some("created") => None,
            Some("attached" | "adopted") => Some("dux did not create it"),
            _ => Some("dux does not know its origin"),
        }
    }
}

/// A kept branch dux will not delete, and why.
#[derive(Clone, Deserialize, Serialize)]
struct UndeletableBranch {
    name: String,
    why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl LeftoverEntry {
    /// The origin of deletable branch `name`; one the listing does not name
    /// has an origin dux does not know.
    fn origin_of(&self, name: &str) -> BranchOrigin {
        self.branch_origins
            .iter()
            .find(|origin| origin.name == name)
            .cloned()
            .unwrap_or_else(|| BranchOrigin {
                name: name.to_string(),
                provenance: Some("unknown".to_string()),
            })
    }

    /// Each deletable branch with its origin, as the listing's table says it.
    fn origins(&self) -> String {
        self.branches
            .iter()
            .map(|branch| format!("{branch}: {}", self.origin_of(branch).describe()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl UndeletableBranch {
    /// The branch and why dux keeps it, in words.
    fn describe(&self) -> String {
        format!("{} ({})", self.name, self.why())
    }

    /// Why dux keeps the branch.
    fn why(&self) -> String {
        match (self.why.as_str(), &self.path, &self.reason) {
            ("no_commit", ..) => "it has no commit".to_string(),
            ("checked_out", Some(path), _) => format!("it is checked out at {path}"),
            ("moved", ..) => "it moved since the folder was left".to_string(),
            (_, _, Some(reason)) => format!("git could not check it: {reason}"),
            _ => "dux cannot tell whether it is safe to delete".to_string(),
        }
    }
}

/// A worktree the manager lists but never removes, as the removal reads it.
#[derive(Deserialize)]
struct UnmanagedEntry {
    worktree_path: String,
    #[serde(default)]
    branch: Option<String>,
}

#[derive(Deserialize)]
struct Listed {
    #[serde(default)]
    entries: Vec<ManagedEntry>,
    #[serde(default)]
    leftovers: Vec<LeftoverEntry>,
    /// The person's own worktrees.
    #[serde(default)]
    persons: Vec<UnmanagedEntry>,
    /// The worktrees dux cannot tell who made that it does not remove.
    #[serde(default)]
    unknown: Vec<UnmanagedEntry>,
}

/// One worktree of the listing a removal can name: one the manager removes,
/// or one it lists but never removes.
enum Named<'a> {
    /// One of the manager's entries.
    Managed(&'a ManagedEntry),
    /// One the person made.
    Persons(&'a UnmanagedEntry),
    /// One dux cannot tell who made that it does not remove.
    Unknown(&'a UnmanagedEntry),
}

impl Named<'_> {
    fn path(&self) -> &str {
        match self {
            Self::Managed(entry) => &entry.worktree_path,
            Self::Persons(entry) | Self::Unknown(entry) => &entry.worktree_path,
        }
    }

    fn branch(&self) -> Option<&str> {
        match self {
            Self::Managed(entry) => entry.branch.as_deref(),
            Self::Persons(entry) | Self::Unknown(entry) => entry.branch.as_deref(),
        }
    }
}

/// The manager's listing of project `query`: its id, its name and the listing.
fn listing(client: &Client, query: &str) -> Result<(String, String, Listed), CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    let listed = client.get_json(&format!(
        "/api/v1/projects/{}/worktrees",
        segment(&project.id)
    ))?;
    Ok((project.id.clone(), project.name.clone(), listed))
}

/// The one item whose folder `query` names, by its whole path, its folder's
/// name, or (`branch`) the branch it keeps.
fn pick<'a, T>(
    items: &'a [T],
    query: &str,
    path: impl Fn(&T) -> &str,
    branch: impl Fn(&T) -> Vec<&str>,
    what: &str,
    project: &str,
) -> Result<&'a T, CliError> {
    let wanted = match query.trim_end_matches('/') {
        "" => query,
        trimmed => trimmed,
    };
    if let Some(item) = items.iter().find(|item| path(item) == wanted) {
        return Ok(item);
    }
    let named: Vec<&T> = items
        .iter()
        .filter(|item| {
            std::path::Path::new(path(item))
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == wanted)
                || branch(item).contains(&wanted)
        })
        .collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => Err(CliError::new(
            Exit::Failed,
            format!("Project {project} has no {what} whose folder or branch is {query}."),
        )),
        many => {
            let paths: Vec<&str> = many.iter().map(|item| path(item)).collect();
            Err(CliError::new(
                Exit::Usage,
                format!(
                    "{} {what}s of project {project} match {query}; name one by its folder's \
                     whole path: {}",
                    many.len(),
                    paths.join(", ")
                ),
            ))
        }
    }
}

/// A planned `dux projects worktrees rm`.
#[derive(Debug)]
pub struct WorktreeRemoval {
    /// The question asked before it goes ahead, naming the project, the folder
    /// and the branch, and what happens to the branch.
    pub question: String,
    path: String,
    worktree: String,
    branch: Option<String>,
}

/// `dux projects worktrees rm <project> <worktree>`: plan the removal of one
/// of the project's managed worktrees, found by its folder or its branch.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `project` names no single project, or
/// `worktree` names none of its worktrees or several.
pub fn worktrees_rm(
    client: &Client,
    project: &str,
    worktree: &str,
    branch: BranchOnRemoval,
) -> Result<WorktreeRemoval, CliError> {
    let (id, name, listed) = listing(client, project)?;
    let named: Vec<Named<'_>> = listed
        .entries
        .iter()
        .map(Named::Managed)
        .chain(listed.persons.iter().map(Named::Persons))
        .chain(listed.unknown.iter().map(Named::Unknown))
        .collect();
    let entry = match pick(
        &named,
        worktree,
        Named::path,
        |entry| entry.branch().into_iter().collect(),
        "worktree",
        &name,
    )? {
        Named::Managed(entry) => entry,
        Named::Persons(entry) => {
            return Err(CliError::new(
                Exit::Usage,
                format!(
                    "dux did not create the worktree at {}: it is yours, so dux never removes \
                     it or its branch. Remove it yourself with git worktree remove if you no \
                     longer want it.",
                    entry.worktree_path
                ),
            ));
        }
        Named::Unknown(entry) => {
            return Err(CliError::new(
                Exit::Usage,
                format!(
                    "dux cannot tell who made the worktree at {}, so it does not remove it or \
                     its branch. Remove it yourself with git worktree remove if you no longer \
                     want it.",
                    entry.worktree_path
                ),
            ));
        }
    };
    // A worktree dux made that this project does not remove says why on its row; one held
    // or in use is the running dux's to refuse, in its own words.
    if let Some(why) = entry
        .note
        .as_ref()
        .filter(|_| entry.removal.as_deref() == Some("elsewhere"))
    {
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "dux does not remove the worktree at {} from project {name}: {}",
                entry.worktree_path,
                why.plain()
            ),
        ));
    }
    if entry.folder.as_deref() == Some("gone") {
        return gone_folder_removal(&id, &name, entry, branch);
    }
    if entry.maker_unknown() {
        return unknown_maker_removal(&id, &name, entry, branch);
    }
    let changes = if entry.dirty {
        " and its uncommitted changes"
    } else {
        ""
    };
    let worktree = &entry.worktree_path;
    // The manager's listing records who made the branch of no worktree it
    // offers, so dux cannot tell whether it created one: it is kept.
    let delete = branch == BranchOnRemoval::Delete;
    let question = match (&entry.branch, branch) {
        (None, _) => format!(
            "Remove the worktree at {worktree}, which is on no branch,{changes} from project {name}"
        ),
        (Some(kept), BranchOnRemoval::Keep) => format!(
            "Keep branch {kept} and remove the worktree at {worktree}{changes} from project {name}"
        ),
        (Some(kept), BranchOnRemoval::IfDuxCreatedIt) => format!(
            "Keep branch {kept} (--delete-branch deletes it too) and remove the worktree at \
             {worktree}{changes} from project {name}"
        ),
        (Some(deleted), BranchOnRemoval::Delete) => format!(
            "Delete branch {deleted} and remove the worktree at {worktree}{changes} from project \
             {name}"
        ),
    };
    Ok(WorktreeRemoval {
        question,
        path: format!(
            "/api/v1/projects/{}/worktrees?path={}&delete_branch={}",
            segment(&id),
            segment(&entry.worktree_path),
            delete && entry.branch.is_some()
        ),
        worktree: entry.worktree_path.clone(),
        branch: entry.branch.clone(),
    })
}

/// The removal of `entry`, a worktree of project `name` (id `id`) whose folder is not there,
/// whoever made it: its question says the removal only unregisters it and its branch stays,
/// and a request to delete its branch is refused.
fn gone_folder_removal(
    id: &str,
    name: &str,
    entry: &ManagedEntry,
    branch: BranchOnRemoval,
) -> Result<WorktreeRemoval, CliError> {
    let worktree = &entry.worktree_path;
    if branch == BranchOnRemoval::Delete {
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "The folder of the worktree at {worktree} is not there, so dux only unregisters \
                 the worktree from git and does not delete its branch. Run the command again \
                 without --delete-branch to unregister it and keep its branch."
            ),
        ));
    }
    let told =
        crate::worktree_manager::gone_folder_removal_prose(worktree, entry.branch.as_deref())
            .plain();
    Ok(WorktreeRemoval {
        question: format!("{told} Unregister the worktree at {worktree} from project {name}"),
        path: format!(
            "/api/v1/projects/{}/worktrees?path={}&delete_branch=false{}",
            segment(id),
            segment(worktree),
            if entry.maker_unknown() {
                "&maker_unknown=true"
            } else {
                ""
            },
        ),
        worktree: worktree.clone(),
        branch: entry.branch.clone(),
    })
}

/// The removal of `entry`, a worktree of project `name` (id `id`) that dux
/// cannot tell it made: its question says so, counts its uncommitted files and
/// says its branch is kept, and the request says the person was told. A
/// request to delete its branch is refused, since dux deletes only branches it
/// knows it created.
fn unknown_maker_removal(
    id: &str,
    name: &str,
    entry: &ManagedEntry,
    branch: BranchOnRemoval,
) -> Result<WorktreeRemoval, CliError> {
    let worktree = &entry.worktree_path;
    if branch == BranchOnRemoval::Delete {
        return Err(CliError::new(
            Exit::Usage,
            format!(
                "dux cannot tell whether you or dux made the worktree at {worktree}, so it does \
                 not delete its branch: it deletes only branches it knows it created. Run the \
                 command again without --delete-branch to remove the worktree and keep its \
                 branch."
            ),
        ));
    }
    let dirty = match entry.uncommitted_files {
        _ if entry.folder.as_deref() == Some("gone") => {
            crate::worktree_manager::DirtyState::NoFolder
        }
        Some(0) => crate::worktree_manager::DirtyState::Clean,
        files @ Some(_) => crate::worktree_manager::DirtyState::Dirty { files },
        None if entry.dirty => crate::worktree_manager::DirtyState::Dirty { files: None },
        None => crate::worktree_manager::DirtyState::Clean,
    };
    let told = crate::worktree_manager::unknown_maker_removal_prose(
        worktree,
        entry.branch.as_deref(),
        &dirty,
    )
    .plain();
    Ok(WorktreeRemoval {
        question: format!("{told} Remove the worktree at {worktree} from project {name}"),
        path: format!(
            "/api/v1/projects/{}/worktrees?path={}&delete_branch=false&maker_unknown=true",
            segment(id),
            segment(worktree),
        ),
        worktree: worktree.clone(),
        branch: entry.branch.clone(),
    })
}

/// Send a planned worktree removal and say what became of the worktree and
/// its branch. A branch git refused to delete leaves the removal partly done.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses the removal, when git refused to delete the
/// branch, and when the dux's answer leaves the outcome unknown.
pub fn perform_worktree_removal(
    client: &Client,
    removal: &WorktreeRemoval,
) -> Result<String, CliError> {
    #[derive(Deserialize)]
    struct Removed {
        #[serde(default)]
        branch: Option<BranchReply>,
    }
    #[derive(Deserialize)]
    struct BranchReply {
        name: String,
        outcome: String,
        #[serde(default)]
        reason: Option<String>,
    }
    let reply = client.send(Request {
        method: Method::Delete,
        path: removal.path.clone(),
        body: None,
        bearer: None,
        timeout: None,
    })?;
    if reply.status != 200 {
        return Err(client
            .unexpected_change_reply(&reply)
            .unwrap_or_else(|| client.refusal(&reply)));
    }
    let removed: Removed = serde_json::from_slice(&reply.body).map_err(|error| {
        client.error(
            Exit::Unknown,
            format!(
                "took the removal, but its answer could not be read: {error}. Whether the \
                 worktree was removed is therefore unknown. Check before running it again."
            ),
        )
    })?;
    let Some(branch) = removed.branch else {
        return Ok(match &removal.branch {
            Some(kept) => format!(
                "Removed the worktree at {}. Its branch {kept} was kept.\n",
                removal.worktree
            ),
            None => format!("Removed the worktree at {}.\n", removal.worktree),
        });
    };
    let deletion = match branch.outcome.as_str() {
        "deleted" => BranchDeletion::Deleted,
        "already_gone" => BranchDeletion::AlreadyGone,
        _ => BranchDeletion::Refused {
            reason: branch
                .reason
                .unwrap_or_else(|| "git gave no reason".to_string()),
        },
    };
    let report = removal_report(
        &removal.worktree,
        Some(&BranchOutcome {
            name: branch.name,
            deletion,
        }),
    );
    let sentence = report.message.message().to_string();
    if report.warning {
        return Err(CliError::new(Exit::Failed, sentence));
    }
    Ok(format!("{sentence}\n"))
}

/// `dux projects leftovers ls <project>`: the folders a removal left behind,
/// with the branches each keeps and whether dux can delete them.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `project` names no single project.
pub fn leftovers_ls(client: &Client, project: &str, shape: Shape) -> Result<String, CliError> {
    let (_, _, listed) = listing(client, project)?;
    let rows = listed
        .leftovers
        .into_iter()
        .map(|folder| {
            let kept: Vec<String> = folder
                .undeletable
                .iter()
                .map(UndeletableBranch::describe)
                .collect();
            Row {
                id: folder.path.clone(),
                cells: vec![
                    folder.path.clone(),
                    if folder.folder_present {
                        "present"
                    } else {
                        "gone"
                    }
                    .to_string(),
                    folder.branches.join(", "),
                    folder.origins(),
                    kept.join(", "),
                    folder.in_use.clone().unwrap_or_default(),
                ],
                json: serde_json::to_value(&folder).unwrap_or_default(),
            }
        })
        .collect();
    Ok(output::render(
        &Listing {
            headers: vec![
                "PATH",
                "FOLDER",
                "DELETABLE BRANCHES",
                "BRANCH ORIGIN",
                "KEPT BRANCHES",
                "IN USE",
            ],
            rows,
        },
        shape,
    ))
}

/// Which kept branches `dux projects leftovers rm` deletes with the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftoverBranches {
    /// None of them, the default.
    None,
    /// Each one named (`--delete-branch`).
    Named(Vec<String>),
    /// Every one dux created and can delete (`--delete-branches`).
    Deletable,
}

/// A planned `dux projects leftovers rm`.
#[derive(Debug)]
pub struct LeftoverRemoval {
    /// The question asked before it goes ahead, naming the folder and every
    /// branch it deletes.
    pub question: String,
    path: String,
    body: Value,
}

/// `dux projects leftovers rm <project> <folder>`: plan deleting one left-over
/// folder and the branches `branches` picks. A named branch the folder keeps
/// but dux cannot delete, or does not keep, is refused before anything is sent.
/// A branch dux did not create, or whose origin it does not know, is deleted
/// only when named.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, `project` names no single project, `folder`
/// names none of its left-over folders or several, or a named branch cannot be deleted with it.
pub fn leftovers_rm(
    client: &Client,
    project: &str,
    folder: &str,
    branches: &LeftoverBranches,
) -> Result<LeftoverRemoval, CliError> {
    let (id, name, listed) = listing(client, project)?;
    let entry = pick(
        &listed.leftovers,
        folder,
        |entry| &entry.path,
        |entry| entry.branches.iter().map(String::as_str).collect(),
        "left-over folder",
        &name,
    )?;
    let deleted: Vec<String> = match branches {
        LeftoverBranches::None => Vec::new(),
        LeftoverBranches::Deletable => entry
            .branches
            .iter()
            .filter(|branch| entry.origin_of(branch).dux_created())
            .cloned()
            .collect(),
        LeftoverBranches::Named(named) => {
            if let Some(stray) = named.iter().find(|branch| !entry.branches.contains(branch)) {
                let can =
                    if let Some(kept) = entry.undeletable.iter().find(|kept| &kept.name == stray) {
                        kept.why()
                    } else if entry.branches.is_empty() {
                        "it keeps no branch dux can delete".to_string()
                    } else {
                        format!("dux can delete {}", entry.branches.join(", "))
                    };
                return Err(CliError::new(
                    Exit::Usage,
                    format!(
                        "The left-over folder at {} cannot have branch {stray} deleted with it: \
                         {can}. Nothing was changed.",
                        entry.path
                    ),
                ));
            }
            named.clone()
        }
    };
    let kept: Vec<&str> = entry
        .branches
        .iter()
        .filter(|branch| !deleted.contains(branch))
        .map(String::as_str)
        .collect();
    // Each branch dux did not create is named for its origin; one kept only
    // for that says how to delete it too.
    let named = |branch: &str, hint: bool| {
        let Some(origin) = entry.origin_of(branch).not_created_by_dux() else {
            return branch.to_string();
        };
        if hint {
            format!("{branch} ({origin}; --delete-branch {branch} deletes it too)")
        } else {
            format!("{branch} ({origin})")
        }
    };
    let hint = *branches == LeftoverBranches::Deletable;
    let deleted_named: Vec<String> = deleted.iter().map(|branch| named(branch, false)).collect();
    let kept_named: Vec<String> = kept.iter().map(|branch| named(branch, hint)).collect();
    let mut clauses = Vec::new();
    if let Some(clause) = branch_clause("delete", &deleted_named) {
        clauses.push(clause);
    }
    if let Some(clause) = branch_clause("keep", &kept_named) {
        clauses.push(clause);
    }
    // A folder already gone leaves only its record and its branches to clear.
    clauses.push(if entry.folder_present {
        format!(
            "delete the left-over folder at {} of project {name}",
            entry.path
        )
    } else {
        format!(
            "clear the left-over folder at {}, which is already gone from disk, from project \
             {name}",
            entry.path
        )
    });
    let question = super::sentence_start(&match clauses.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, init)) => format!("{}, and {last}", init.join(", ")),
        None => String::new(),
    });
    Ok(LeftoverRemoval {
        question,
        path: format!("/api/v1/projects/{}/leftover-folders/delete", segment(&id)),
        body: json!({ "path": entry.path, "delete_branches": deleted }),
    })
}

/// `delete branch a`, `keep branches a and b`; `None` for no branches.
fn branch_clause(verb: &str, branches: &[String]) -> Option<String> {
    match branches {
        [] => None,
        [one] => Some(format!("{verb} branch {one}")),
        [init @ .., last] => Some(format!("{verb} branches {} and {last}", init.join(", "))),
    }
}

/// Send a planned left-over folder deletion and print the dux's sentence. The
/// dux answers a deletion it declined, or did only in part, as a warning in a
/// plain answer: that is a failure here, in its words.
///
/// # Errors
///
/// Fails when the dux cannot be reached, refuses or declines the deletion, does only part of it,
/// or answers so that the outcome is unknown.
pub fn perform_leftover_removal(
    client: &Client,
    removal: &LeftoverRemoval,
) -> Result<String, CliError> {
    #[derive(Deserialize)]
    struct Deleted {
        warning: bool,
        message: String,
    }
    let reply = client.send(Request {
        method: Method::Post,
        path: removal.path.clone(),
        body: Some(removal.body.to_string().into_bytes()),
        bearer: None,
        timeout: None,
    })?;
    if reply.status != 200 {
        return Err(client
            .unexpected_change_reply(&reply)
            .unwrap_or_else(|| client.refusal(&reply)));
    }
    let deleted: Deleted = serde_json::from_slice(&reply.body).map_err(|error| {
        client.error(
            Exit::Unknown,
            format!(
                "took the deletion, but its answer could not be read: {error}. Whether the \
                 folder was removed is therefore unknown. Check before running it again."
            ),
        )
    })?;
    // Every declined or partial deletion is a warning; a clean one, of a
    // folder that was there or already gone, is not.
    if deleted.warning {
        return Err(CliError::new(Exit::Failed, deleted.message));
    }
    Ok(format!("{}\n", deleted.message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::test_server::{BUILD, FakeDux, Reply, Seen, private_dir};

    const PROJECTS: &str = r#"[{"id":"p1","name":"app","path":"/src/app"}]"#;
    const LISTING: &str = r#"{
        "entries":[
            {"worktree_path":"/wt/app/feat","branch_name":"feat","branch":"feat","dirty":true,
             "removal":"offered"},
            {"worktree_path":"/wt/app/loose","branch_name":"detached abc1234","branch":null,
             "removal":"offered"},
            {"worktree_path":"/wt/other/feat-2","branch_name":"feat-2","branch":"feat-2",
             "removal":"offered"},
            {"worktree_path":"/wt/app/two","branch_name":"feat-2","branch":"feat-2",
             "removal":"offered"},
            {"worktree_path":"/wt/app/feat/feature-x","branch_name":"feature-x",
             "branch":"feature-x","dirty":true,"maker":"unknown","uncommitted_files":2,
             "maker_doubt":"in_dux_folder","removal":"offered"},
            {"worktree_path":"/wt/beta/theirs","branch_name":"theirs","branch":"theirs",
             "removal":"elsewhere","note":["dux made it for project ",
             {"name":"beta","quoted":false},", so remove it from that project's worktrees."]},
            {"worktree_path":"/wt/app/vanished","branch_name":"vanished","branch":"vanished",
             "maker":"unknown","maker_doubt":"in_dux_folder","removal":"offered","folder":"gone",
             "note":["Its folder is gone, so removing it only unregisters it from git and keeps its branch."]}
        ],
        "leftovers":[
            {"path":"/wt/app/old","folder_present":true,"branches":["old","older"],
             "branch_origins":[{"name":"old","provenance":"created"},
                               {"name":"older","provenance":"created"}],
             "undeletable":[{"name":"held","why":"checked_out","path":"/wt/app/feat"}],
             "branch_provenance":"created","left_by":"agent","offers_delete":true,"in_use":null},
            {"path":"/wt/app/gone","folder_present":false,"branches":["stale","were"],
             "branch_origins":[{"name":"stale","provenance":null},{"name":"were","provenance":null}],
             "undeletable":[],"branch_provenance":null,"left_by":"manager","offers_delete":true},
            {"path":"/wt/app/theirs","folder_present":true,"branches":["mine"],
             "branch_origins":[{"name":"mine","provenance":"attached"}],
             "undeletable":[],"branch_provenance":"attached","left_by":"agent","offers_delete":true},
            {"path":"/wt/app/mixed","folder_present":true,"branches":["ours","pre"],
             "branch_origins":[{"name":"ours","provenance":"created"},
                               {"name":"pre","provenance":"attached"}],
             "undeletable":[],"branch_provenance":"attached","left_by":"agent","offers_delete":true},
            {"path":"/wt/app/merged","folder_present":true,"branches":["made","kept"],
             "branch_origins":[{"name":"made","provenance":"created"},
                               {"name":"kept","provenance":null}],
             "undeletable":[],"branch_provenance":"created","left_by":"agent","offers_delete":true}
        ],
        "persons":[
            {"worktree_path":"/src/mine","worktree_label":"/src/mine","branch_name":"mine",
             "branch":"mine","agent_id":null,"unavailable":null},
            {"worktree_path":"/src/taken","worktree_label":"/src/taken","branch_name":"taken",
             "branch":"taken","agent_id":"a1",
             "unavailable":{"kind":"held_by_agent","name":"fixer"}}
        ],
        "unknown":[
            {"worktree_path":"/wt/app/linked","worktree_label":"/wt/app/linked",
             "branch_name":"linked","branch":"linked","agent_id":null,
             "unavailable":{"kind":"maker_unknown","doubt":"through_link"},
             "maker_doubt":"through_link"}
        ]
    }"#;

    struct Dux {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    fn dux(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Dux {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| {
            match (seen.method.as_str(), seen.path.as_str()) {
                (_, "/api/v1/build") => Reply::json(200, BUILD),
                (_, "/api/v1/projects") => Reply::json(200, PROJECTS),
                ("GET", "/api/v1/projects/p1/worktrees") => Reply::json(200, LISTING),
                _ => answer(seen),
            }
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

    fn changes(dux: &Dux) -> Vec<(String, String, String)> {
        dux.fake
            .seen()
            .into_iter()
            .filter(|seen| seen.method != "GET")
            .map(|seen| (seen.method, seen.path, seen.body))
            .collect()
    }

    #[test]
    fn a_worktree_removal_names_the_folder_the_branch_and_its_fate() {
        let dux = reads();
        let c = &dux.client;
        let kept = worktrees_rm(c, "app", "feat", BranchOnRemoval::IfDuxCreatedIt).unwrap();
        assert_eq!(
            kept.question,
            "Keep branch feat (--delete-branch deletes it too) and remove the worktree at \
             /wt/app/feat and its uncommitted changes from project app"
        );
        let kept = worktrees_rm(c, "app", "feat", BranchOnRemoval::Keep).unwrap();
        assert_eq!(
            kept.question,
            "Keep branch feat and remove the worktree at /wt/app/feat and its uncommitted \
             changes from project app"
        );
        let deleted = worktrees_rm(c, "app", "/wt/app/feat/", BranchOnRemoval::Delete).unwrap();
        assert_eq!(
            deleted.question,
            "Delete branch feat and remove the worktree at /wt/app/feat and its uncommitted \
             changes from project app"
        );
        let clean = worktrees_rm(c, "app", "/wt/app/two", BranchOnRemoval::IfDuxCreatedIt).unwrap();
        assert_eq!(
            clean.question,
            "Keep branch feat-2 (--delete-branch deletes it too) and remove the worktree at \
             /wt/app/two from project app"
        );
        let loose = worktrees_rm(c, "app", "loose", BranchOnRemoval::Delete).unwrap();
        assert_eq!(
            loose.question,
            "Remove the worktree at /wt/app/loose, which is on no branch, from project app"
        );
        assert!(
            loose.path.ends_with("&delete_branch=false"),
            "{}",
            loose.path
        );
    }

    /// A worktree dux cannot tell it made is removed only after a question
    /// that says so, counts its uncommitted files and keeps its branch; asking
    /// to delete its branch is refused before anything is sent.
    #[test]
    fn a_worktree_dux_cannot_tell_it_made_is_asked_about_as_such_and_keeps_its_branch() {
        let dux = reads();
        let c = &dux.client;
        let refused = worktrees_rm(c, "app", "feature-x", BranchOnRemoval::Delete).unwrap_err();
        assert_eq!(refused.exit, Exit::Usage);
        assert!(
            refused
                .message
                .contains("deletes only branches it knows it created"),
            "{}",
            refused.message
        );
        let removal = worktrees_rm(c, "app", "feature-x", BranchOnRemoval::IfDuxCreatedIt).unwrap();
        assert_eq!(
            removal.question,
            "dux cannot tell whether you or dux made the worktree at /wt/app/feat/feature-x, so \
             it may hold your work. It has 2 uncommitted files, and removing the worktree \
             deletes them. Its branch feature-x is kept: dux deletes only branches it knows it \
             created. Remove the worktree at /wt/app/feat/feature-x from project app"
        );
        assert!(
            removal
                .path
                .ends_with("&delete_branch=false&maker_unknown=true"),
            "{}",
            removal.path
        );
        assert_eq!(changes(&dux), Vec::new());
    }

    /// The listing names who made each worktree, the person's and those dux
    /// cannot tell who made included, with the reason for the latter, and
    /// says of each whether an agent can be started in it.
    #[test]
    fn the_listing_says_who_made_each_worktree_and_whether_an_agent_can_start_in_it() {
        let dux = dux(|seen| match seen.path.as_str() {
            "/api/v1/sessions" => Reply::json(200, "[]"),
            _ => Reply::json(404, "{}"),
        });
        let table =
            crate::client::workspace::worktrees_ls(&dux.client, "app", Shape::Table).unwrap();
        let row = |path: &str| {
            table
                .lines()
                .find(|line| line.starts_with(&format!("{path} ")))
                .unwrap_or_else(|| panic!("{path} is listed:\n{table}"))
                .to_string()
        };
        let has = |line: &str, cell: &str| line.split_whitespace().any(|word| word == cell);
        assert!(
            table.lines().next().unwrap().contains("NEW AGENT"),
            "{table}"
        );
        let mine = row("/src/mine");
        assert!(has(&mine, "you") && has(&mine, "yes"), "{mine}");
        let taken = row("/src/taken");
        assert!(has(&taken, "you") && has(&taken, "no"), "{taken}");
        assert!(has(&taken, "a1"), "{taken}");
        let linked = row("/wt/app/linked");
        assert!(
            linked.contains(
                "dux cannot tell who made it: it is reached through a link into or out of \
                 dux's own worktree folder."
            ),
            "{linked}"
        );
        assert!(has(&linked, "no"), "{linked}");
        let in_doubt = row("/wt/app/feat/feature-x");
        assert!(
            in_doubt.contains("dux cannot tell who made it: it is in dux's own worktree folder"),
            "{in_doubt}"
        );
        assert!(has(&row("/wt/app/feat"), "dux"));
        let theirs = row("/wt/beta/theirs");
        assert!(
            has(&theirs, "dux") && theirs.contains("remove it from that project's worktrees."),
            "{theirs}"
        );
        assert!(
            row("/wt/app/vanished").contains("Its folder is gone"),
            "{table}"
        );

        let json = crate::client::workspace::worktrees_ls(&dux.client, "app", Shape::Json).unwrap();
        let rows: Vec<Value> = serde_json::from_str(&json).unwrap();
        let made_by = |path: &str| {
            rows.iter()
                .find(|row| row["worktree_path"] == path)
                .map(|row| (row["made_by"].clone(), row["agent_can_start"].clone()))
        };
        assert_eq!(made_by("/src/mine"), Some((json!("you"), json!(true))));
        assert_eq!(
            made_by("/wt/app/linked"),
            Some((json!("unknown"), json!(false)))
        );
        assert_eq!(made_by("/wt/app/feat"), Some((json!("dux"), json!(false))));
    }

    /// A worktree dux made that this project does not remove is refused saying why, before
    /// anything is sent; one whose folder is gone is asked about as only unregistered, its
    /// branch kept, and a request to delete its branch is refused.
    #[test]
    fn a_worktree_not_removed_here_is_refused_and_a_gone_one_only_unregistered() {
        let dux = reads();
        let c = &dux.client;
        let theirs = worktrees_rm(c, "app", "theirs", BranchOnRemoval::Keep).unwrap_err();
        assert_eq!(theirs.exit, Exit::Usage);
        assert_eq!(
            theirs.message,
            "dux does not remove the worktree at /wt/beta/theirs from project app: dux made it \
             for project beta, so remove it from that project's worktrees."
        );
        let vanished = worktrees_rm(c, "app", "vanished", BranchOnRemoval::IfDuxCreatedIt).unwrap();
        assert!(
            vanished.question.contains(
                "is not there; it may be on a disk that is not mounted. Removing the worktree \
                 only unregisters it from git, deleting git's own entry for it; nothing in your \
                 folders is touched. Its branch vanished stays."
            ),
            "{}",
            vanished.question
        );
        assert!(
            vanished.path.contains("delete_branch=false"),
            "{}",
            vanished.path
        );
        let with_branch = worktrees_rm(c, "app", "vanished", BranchOnRemoval::Delete).unwrap_err();
        assert_eq!(with_branch.exit, Exit::Usage);
        assert_eq!(changes(&dux), Vec::new());
    }

    /// A worktree the person made, or one dux cannot tell who made that it
    /// does not remove, is refused by name before anything is sent.
    #[test]
    fn a_worktree_dux_does_not_remove_is_refused_saying_why() {
        let dux = reads();
        let mine = worktrees_rm(&dux.client, "app", "mine", BranchOnRemoval::Keep).unwrap_err();
        assert_eq!(mine.exit, Exit::Usage);
        assert!(
            mine.message
                .contains("dux did not create the worktree at /src/mine"),
            "{}",
            mine.message
        );
        let linked =
            worktrees_rm(&dux.client, "app", "/wt/app/linked", BranchOnRemoval::Keep).unwrap_err();
        assert_eq!(linked.exit, Exit::Usage);
        assert!(
            linked
                .message
                .contains("dux cannot tell who made the worktree at /wt/app/linked"),
            "{}",
            linked.message
        );
        assert_eq!(changes(&dux), Vec::new());
    }

    #[test]
    fn a_worktree_named_by_none_or_by_several_is_refused_before_anything_is_sent() {
        let dux = reads();
        let none = worktrees_rm(&dux.client, "app", "ghost", BranchOnRemoval::Keep).unwrap_err();
        assert_eq!(none.exit, Exit::Failed);
        assert_eq!(
            none.message,
            "Project app has no worktree whose folder or branch is ghost."
        );
        let several =
            worktrees_rm(&dux.client, "app", "feat-2", BranchOnRemoval::Keep).unwrap_err();
        assert_eq!(several.exit, Exit::Usage);
        assert!(
            several.message.ends_with("/wt/other/feat-2, /wt/app/two"),
            "{}",
            several.message
        );
        assert_eq!(changes(&dux), Vec::new());
    }

    #[test]
    fn a_removal_says_what_became_of_the_branch_and_a_refused_branch_is_a_failure() {
        let dux = dux(|seen| {
            if seen.path.contains("delete_branch=true") {
                Reply::json(
                    200,
                    r#"{"branch":{"name":"feat","outcome":"refused","reason":"error: branch 'feat' is used by worktree at '/x'"}}"#,
                )
            } else {
                Reply::json(200, "{}")
            }
        });
        let c = &dux.client;
        let kept = worktrees_rm(c, "app", "feat", BranchOnRemoval::Keep).unwrap();
        assert_eq!(
            perform_worktree_removal(c, &kept).unwrap(),
            "Removed the worktree at /wt/app/feat. Its branch feat was kept.\n"
        );
        let refused = worktrees_rm(c, "app", "feat", BranchOnRemoval::Delete).unwrap();
        let failed = perform_worktree_removal(c, &refused).unwrap_err();
        assert_eq!(failed.exit, Exit::Failed);
        assert!(
            failed.message.starts_with(
                "Removed the worktree at /wt/app/feat, but its branch is still there. Git \
                 refused to delete branch \"feat\": branch 'feat' is used by worktree at '/x'."
            ),
            "{}",
            failed.message
        );
    }

    #[test]
    fn a_removal_the_dux_refuses_or_answers_with_a_server_error_is_never_a_success() {
        let dux = dux(|seen| {
            if seen.path.contains("loose") {
                Reply::json(500, "worktree removal failed: task panicked")
            } else {
                Reply::with_headers(
                    409,
                    &[(crate::answer::REASON_HEADER, "in-the-way".to_string())],
                    "an agent is working in that directory, or one is being created on it; \
                     delete that agent first",
                )
            }
        });
        let c = &dux.client;
        let held = worktrees_rm(c, "app", "feat", BranchOnRemoval::Keep).unwrap();
        let refused = perform_worktree_removal(c, &held).unwrap_err();
        assert_eq!(refused.exit, Exit::Refused);
        assert!(
            refused
                .message
                .starts_with("an agent is working in that directory")
        );
        let loose = worktrees_rm(c, "app", "loose", BranchOnRemoval::Keep).unwrap();
        assert_eq!(
            perform_worktree_removal(c, &loose).unwrap_err().exit,
            Exit::Unknown
        );
    }

    /// A 200 answer whose body cannot be read leaves the removal's outcome
    /// unknown, so the sentence says so and sends the user to check before
    /// running it again.
    #[test]
    fn an_unreadable_answer_to_a_removal_says_whether_it_happened_is_unknown() {
        let dux = dux(|_| Reply::json(200, "not json"));
        let c = &dux.client;
        let removal = worktrees_rm(c, "app", "feat", BranchOnRemoval::Keep).unwrap();
        let error = perform_worktree_removal(c, &removal).unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert_eq!(
            error.message,
            "This machine's dux took the removal, but its answer could not be read: expected \
             ident at line 1 column 2. Whether the worktree was removed is therefore unknown. \
             Check before running it again."
        );
        assert!(
            !error.message.contains("then try again"),
            "{}",
            error.message
        );

        let planned = leftovers_rm(c, "app", "old", &LeftoverBranches::None).unwrap();
        let error = perform_leftover_removal(c, &planned).unwrap_err();
        assert_eq!(error.exit, Exit::Unknown, "{}", error.message);
        assert_eq!(
            error.message,
            "This machine's dux took the deletion, but its answer could not be read: expected \
             ident at line 1 column 2. Whether the folder was removed is therefore unknown. \
             Check before running it again."
        );
        assert!(
            !error.message.contains("then try again"),
            "{}",
            error.message
        );
    }

    #[test]
    fn leftovers_list_each_folder_with_the_branches_dux_can_and_cannot_delete() {
        let dux = reads();
        let table = leftovers_ls(&dux.client, "app", Shape::Table).unwrap();
        assert!(
            table
                .lines()
                .next()
                .unwrap_or_default()
                .contains("BRANCH ORIGIN"),
            "{table}"
        );
        let row = table.lines().nth(1).unwrap_or_default();
        for cell in [
            "/wt/app/old",
            "present",
            "old, older",
            "old: created by dux, older: created by dux",
            "held (it is checked out at /wt/app/feat)",
        ] {
            assert!(row.contains(cell), "{cell}: {table}");
        }
        for (line, origin) in [
            (2, "stale: not recorded, were: not recorded"),
            (3, "mine: existed before its agent"),
            (4, "ours: created by dux, pre: existed before its agent"),
            (5, "made: created by dux, kept: not recorded"),
        ] {
            let row = table.lines().nth(line).unwrap_or_default();
            assert!(row.contains(origin), "{origin}: {table}");
        }
        let json: Value =
            serde_json::from_str(&leftovers_ls(&dux.client, "app", Shape::Json).unwrap()).unwrap();
        assert_eq!(json[0]["branch_provenance"], "created", "{json}");
        assert_eq!(json[0]["left_by"], "agent", "{json}");
    }

    #[test]
    fn a_leftover_removal_names_every_branch_it_deletes_and_refuses_one_it_cannot() {
        let dux = reads();
        let c = &dux.client;
        let none = leftovers_rm(c, "app", "old", &LeftoverBranches::None).unwrap();
        assert_eq!(
            none.question,
            "Keep branches old and older, and delete the left-over folder at /wt/app/old of \
             project app"
        );
        assert_eq!(
            none.body,
            json!({ "path": "/wt/app/old", "delete_branches": [] })
        );
        let all = leftovers_rm(c, "app", "/wt/app/old", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            all.question,
            "Delete branches old and older, and delete the left-over folder at /wt/app/old of \
             project app"
        );
        let one = leftovers_rm(
            c,
            "app",
            "old",
            &LeftoverBranches::Named(vec!["older".to_string()]),
        )
        .unwrap();
        assert_eq!(
            one.question,
            "Delete branch older, keep branch old, and delete the left-over folder at \
             /wt/app/old of project app"
        );
        let held = leftovers_rm(
            c,
            "app",
            "old",
            &LeftoverBranches::Named(vec!["held".to_string()]),
        )
        .unwrap_err();
        assert_eq!(held.exit, Exit::Usage);
        assert_eq!(
            held.message,
            "The left-over folder at /wt/app/old cannot have branch held deleted with it: it is \
             checked out at /wt/app/feat. Nothing was changed."
        );
        let stray = leftovers_rm(
            c,
            "app",
            "old",
            &LeftoverBranches::Named(vec!["nowhere".to_string()]),
        )
        .unwrap_err();
        assert_eq!(
            stray.message,
            "The left-over folder at /wt/app/old cannot have branch nowhere deleted with it: dux \
             can delete old, older. Nothing was changed."
        );
        let gone = leftovers_rm(
            c,
            "app",
            "gone",
            &LeftoverBranches::Named(vec!["stale".to_string()]),
        )
        .unwrap();
        assert_eq!(
            gone.question,
            "Delete branch stale (dux does not know its origin), keep branch were (dux does not \
             know its origin), and clear the left-over folder at /wt/app/gone, which is already \
             gone from disk, from project app"
        );
        assert_eq!(changes(&dux), Vec::new());
    }

    /// Every deletable branch means every one dux created: a branch it did
    /// not create, or whose origin it does not know, goes only when named, and
    /// the question says so of each.
    #[test]
    fn every_deletable_branch_is_only_the_ones_dux_created() {
        let dux = reads();
        let c = &dux.client;
        let theirs = leftovers_rm(c, "app", "theirs", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            theirs.question,
            "Keep branch mine (dux did not create it; --delete-branch mine deletes it too), and \
             delete the left-over folder at /wt/app/theirs of project app"
        );
        assert_eq!(
            theirs.body,
            json!({ "path": "/wt/app/theirs", "delete_branches": [] })
        );
        let named = leftovers_rm(
            c,
            "app",
            "theirs",
            &LeftoverBranches::Named(vec!["mine".to_string()]),
        )
        .unwrap();
        assert_eq!(
            named.question,
            "Delete branch mine (dux did not create it), and delete the left-over folder at \
             /wt/app/theirs of project app"
        );
        assert_eq!(
            named.body,
            json!({ "path": "/wt/app/theirs", "delete_branches": ["mine"] })
        );
        let unrecorded = leftovers_rm(c, "app", "gone", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            unrecorded.question,
            "Keep branches stale (dux does not know its origin; --delete-branch stale deletes it \
             too) and were (dux does not know its origin; --delete-branch were deletes it too), \
             and clear the left-over folder at /wt/app/gone, which is already gone from disk, \
             from project app"
        );
        assert_eq!(changes(&dux), Vec::new());
    }

    /// In a folder holding branches of different origins, each branch is
    /// treated by its own: every deletable branch is exactly the ones dux
    /// created, and the question names each other one for its origin.
    #[test]
    fn each_branch_of_a_folder_is_treated_by_its_own_origin() {
        let dux = reads();
        let c = &dux.client;
        let mixed = leftovers_rm(c, "app", "mixed", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            mixed.body,
            json!({ "path": "/wt/app/mixed", "delete_branches": ["ours"] })
        );
        assert_eq!(
            mixed.question,
            "Delete branch ours, keep branch pre (dux did not create it; --delete-branch pre \
             deletes it too), and delete the left-over folder at /wt/app/mixed of project app"
        );
        let merged = leftovers_rm(c, "app", "merged", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            merged.body,
            json!({ "path": "/wt/app/merged", "delete_branches": ["made"] })
        );
        assert_eq!(
            merged.question,
            "Delete branch made, keep branch kept (dux does not know its origin; --delete-branch \
             kept deletes it too), and delete the left-over folder at /wt/app/merged of project \
             app"
        );
        let named = leftovers_rm(
            c,
            "app",
            "mixed",
            &LeftoverBranches::Named(vec!["ours".to_string(), "pre".to_string()]),
        )
        .unwrap();
        assert_eq!(
            named.question,
            "Delete branches ours and pre (dux did not create it), and delete the left-over \
             folder at /wt/app/mixed of project app"
        );
        assert_eq!(changes(&dux), Vec::new());
    }

    /// The branch choice sent with a worktree removal: only `--delete-branch`
    /// deletes it, since the listing records no worktree's branch origin.
    #[test]
    fn a_worktree_removal_sends_the_branch_choice_it_was_given() {
        let dux = reads();
        for (choice, sent) in [
            (BranchOnRemoval::IfDuxCreatedIt, "false"),
            (BranchOnRemoval::Keep, "false"),
            (BranchOnRemoval::Delete, "true"),
        ] {
            let removal = worktrees_rm(&dux.client, "app", "feat", choice).unwrap();
            assert_eq!(
                removal.path,
                format!(
                    "/api/v1/projects/p1/worktrees?path=%2Fwt%2Fapp%2Ffeat&delete_branch={sent}"
                ),
                "{choice:?}"
            );
        }
    }

    #[test]
    fn a_leftover_deletion_the_dux_declines_prints_its_sentence_and_fails() {
        const DECLINED: &str = "Nothing was deleted from /wt/app/old: a terminal is running in \
                                it. Try again once it has stopped.";
        let dux = dux(|seen| {
            if seen.body.contains("older") {
                Reply::json(
                    200,
                    r#"{"removed":true,"warning":false,"message":"Deleted the left-over folder at /wt/app/old and its branch older."}"#,
                )
            } else {
                Reply::json(
                    200,
                    &json!({ "removed": false, "warning": true, "message": DECLINED }).to_string(),
                )
            }
        });
        let c = &dux.client;
        let declined = leftovers_rm(c, "app", "old", &LeftoverBranches::None).unwrap();
        let failed = perform_leftover_removal(c, &declined).unwrap_err();
        assert_eq!(failed.exit, Exit::Failed);
        assert_eq!(failed.message, DECLINED);
        let deleted = leftovers_rm(
            c,
            "app",
            "old",
            &LeftoverBranches::Named(vec!["older".to_string()]),
        )
        .unwrap();
        assert_eq!(
            perform_leftover_removal(c, &deleted).unwrap(),
            "Deleted the left-over folder at /wt/app/old and its branch older.\n"
        );
        assert_eq!(
            changes(&dux)
                .iter()
                .map(|(method, path, _)| (method.as_str(), path.as_str()))
                .collect::<Vec<_>>(),
            [
                ("POST", "/api/v1/projects/p1/leftover-folders/delete"),
                ("POST", "/api/v1/projects/p1/leftover-folders/delete"),
            ]
        );
    }

    struct AnswerCase {
        label: &'static str,
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: String,
        want_exit: Exit,
        want_snippet: &'static str,
    }

    fn reason_case(
        label: &'static str,
        status: u16,
        reason: &'static str,
        extra: &[(&'static str, &'static str)],
        message: &'static str,
        want_exit: Exit,
        want_snippet: &'static str,
    ) -> AnswerCase {
        let mut headers = vec![(crate::answer::REASON_HEADER, reason.to_string())];
        headers.extend(extra.iter().map(|(k, v)| (*k, (*v).to_string())));
        AnswerCase {
            label,
            status,
            headers,
            body: json!({ "error": reason, "message": message }).to_string(),
            want_exit,
            want_snippet,
        }
    }

    fn check_answer_cases(cases: Vec<AnswerCase>, run: impl Fn(&Client) -> CliError) {
        for case in cases {
            let (status, headers, body) = (case.status, case.headers, case.body);
            let dux = dux(move |_| Reply::with_headers(status, &headers, &body));
            let err = run(&dux.client);
            assert_eq!(err.exit, case.want_exit, "{}: {err}", case.label);
            assert!(
                err.message.contains(case.want_snippet),
                "{}: expected {:?} in {:?}",
                case.label,
                case.want_snippet,
                err.message
            );
        }
    }

    fn unexpected_change_answer_cases() -> Vec<AnswerCase> {
        vec![
            AnswerCase {
                label: "500 reasonless server error",
                status: 500,
                headers: vec![],
                body: "upstream error".into(),
                want_exit: Exit::Unknown,
                want_snippet: "server error 500",
            },
            AnswerCase {
                label: "201 unexpected success status",
                status: 201,
                headers: vec![],
                body: "{}".into(),
                want_exit: Exit::Unknown,
                want_snippet: "whether it was made is unknown",
            },
            AnswerCase {
                label: "204 unexpected success status",
                status: 204,
                headers: vec![],
                body: String::new(),
                want_exit: Exit::Unknown,
                want_snippet: "whether it was made is unknown",
            },
        ]
    }

    /// Decision table over every answer `DELETE /projects/{id}/worktrees` can
    /// send: the CLI prints the server's sentence and exits with the matching
    /// code.
    #[test]
    fn worktree_removal_answers_by_reason_and_exit_code() {
        use crate::answer::{DonePart, SUBJECT_HEADER};
        use crate::client::stated::{DONE_HEADER, FIELD_HEADER};

        let mut cases = vec![
            reason_case(
                "422 branch refused",
                422,
                "refused",
                &[
                    (DONE_HEADER, DonePart::Worktree.token()),
                    (FIELD_HEADER, "delete_branch"),
                ],
                "Removed the worktree at /wt/app/feat, but its branch is still there.",
                Exit::Failed,
                "its branch is still there",
            ),
            reason_case(
                "409 in-the-way",
                409,
                "in-the-way",
                &[],
                "An agent is working in /wt/app/feat.",
                Exit::Refused,
                "An agent is working",
            ),
            reason_case(
                "404 unknown worktree",
                404,
                "unknown",
                &[(SUBJECT_HEADER, "worktree")],
                "/wt/app/feat is not a managed worktree of this project.",
                Exit::Failed,
                "not a managed worktree",
            ),
            reason_case(
                "400 invalid path",
                400,
                "invalid",
                &[(FIELD_HEADER, "path")],
                "Specify the worktree path to remove.",
                Exit::Failed,
                "Specify the worktree path",
            ),
            reason_case(
                "500 failed leftover folder",
                500,
                "failed",
                &[(DONE_HEADER, DonePart::Registration.token())],
                "Git unregistered the worktree, but the folder is in the worktree manager.",
                Exit::Failed,
                "worktree manager",
            ),
            reason_case(
                "500 failed git error",
                500,
                "failed",
                &[],
                "dux could not remove the worktree at /wt/app/feat: git failed.",
                Exit::Failed,
                "git failed",
            ),
            reason_case(
                "503 not-sent",
                503,
                "not-sent",
                &[],
                "dux could not hand the request to its engine.",
                Exit::NotRunning,
                "could not hand the request to its engine",
            ),
            reason_case(
                "503 no-answer",
                503,
                "no-answer",
                &[],
                "dux stopped answering.",
                Exit::Unknown,
                "stopped answering",
            ),
        ];
        cases.extend(unexpected_change_answer_cases());
        check_answer_cases(cases, |client| {
            let planned = worktrees_rm(client, "app", "feat", BranchOnRemoval::Delete).unwrap();
            perform_worktree_removal(client, &planned).unwrap_err()
        });
    }

    #[test]
    fn leftover_removal_already_gone_200_exits_zero() {
        let gone_ok = dux(|_| {
            Reply::json(
                200,
                r#"{"removed":false,"warning":false,"message":"The left-over folder at /wt/app/gone was already gone. Deleted its branch stale."}"#,
            )
        });
        let planned_gone = leftovers_rm(
            &gone_ok.client,
            "app",
            "gone",
            &LeftoverBranches::Named(vec!["stale".to_string()]),
        )
        .unwrap();
        assert_eq!(
            perform_leftover_removal(&gone_ok.client, &planned_gone).unwrap(),
            "The left-over folder at /wt/app/gone was already gone. Deleted its branch stale.\n"
        );
    }

    /// Decision table over every error answer `POST /projects/{id}/leftover-folders/delete`
    /// can send: busy / being removed exits 3, declined / refused branch / still there /
    /// disk failure exits 1, engine stopped exits 4, unanswered exits 6.
    #[test]
    fn leftover_removal_answers_by_reason_and_exit_code() {
        use crate::answer::{DonePart, SUBJECT_HEADER};
        use crate::client::stated::{DONE_HEADER, FIELD_HEADER};

        let mut cases = vec![
            reason_case(
                "404 unknown folder",
                404,
                "unknown",
                &[(SUBJECT_HEADER, "folder")],
                "Nothing was deleted: dux has no record of a left-over folder at /wt/app/old.",
                Exit::Failed,
                "no record of a left-over folder",
            ),
            reason_case(
                "422 refused symlink",
                422,
                "refused",
                &[],
                "Nothing was deleted: /wt/app/old is reached through a symbolic link.",
                Exit::Failed,
                "symbolic link",
            ),
            reason_case(
                "422 refused branch",
                422,
                "refused",
                &[
                    (DONE_HEADER, DonePart::Folder.token()),
                    (FIELD_HEADER, "delete_branches"),
                ],
                "Deleted the left-over folder at /wt/app/old. Branch old was kept.",
                Exit::Failed,
                "Branch old was kept",
            ),
            reason_case(
                "409 in-the-way",
                409,
                "in-the-way",
                &[],
                "Nothing was deleted from /wt/app/old: a terminal is running in it.",
                Exit::Refused,
                "a terminal is running in it",
            ),
            reason_case(
                "500 failed still there",
                500,
                "failed",
                &[(DONE_HEADER, DonePart::FolderPartly.token())],
                "Could not delete everything in /wt/app/old (lock). Stop whatever is still writing there, then delete the folder again; dux's log has the details.",
                Exit::Failed,
                "Could not delete everything",
            ),
            reason_case(
                "500 failed unreadable",
                500,
                "failed",
                &[],
                "Nothing was deleted: could not read /wt/app/old. Check its permissions and try again; dux's log has the details.",
                Exit::Failed,
                "could not read",
            ),
            reason_case(
                "503 not-sent",
                503,
                "not-sent",
                &[],
                "dux could not hand the request to its engine.",
                Exit::NotRunning,
                "could not hand the request to its engine",
            ),
            reason_case(
                "503 no-answer",
                503,
                "no-answer",
                &[],
                "dux stopped answering.",
                Exit::Unknown,
                "stopped answering",
            ),
        ];
        cases.extend(unexpected_change_answer_cases());
        check_answer_cases(cases, |client| {
            let planned = leftovers_rm(client, "app", "old", &LeftoverBranches::None).unwrap();
            perform_leftover_removal(client, &planned).unwrap_err()
        });
    }
}
