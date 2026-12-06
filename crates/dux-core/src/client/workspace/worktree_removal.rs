//! `dux projects worktrees rm` and `dux projects leftovers`: the worktree
//! manager's removals, read from its listing and sent to its routes, which
//! answer with what became of the folder and its branches.

use std::fmt::Write as _;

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
    undeletable: Vec<UndeletableBranch>,
    #[serde(default)]
    in_use: Option<String>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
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
    /// Who made the branches the folder keeps, as the listing records it:
    /// `created`, `attached`, `adopted`, `unknown`, or `None` when the worktree
    /// manager kept them.
    fn provenance(&self) -> Option<&str> {
        self.rest.get("branch_provenance").and_then(Value::as_str)
    }

    /// Whether dux created the branches the folder keeps.
    fn dux_created(&self) -> bool {
        self.provenance() == Some("created")
    }

    /// The branches' origin, in the words of the listing's table.
    fn origin(&self) -> &'static str {
        match self.provenance() {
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
        match self.provenance() {
            Some("created") => None,
            Some("attached" | "adopted") => Some("which dux did not create"),
            _ => Some("whose origin dux does not know"),
        }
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

#[derive(Deserialize)]
struct Listed {
    #[serde(default)]
    entries: Vec<ManagedEntry>,
    #[serde(default)]
    leftovers: Vec<LeftoverEntry>,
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
    let entry = pick(
        &listed.entries,
        worktree,
        |entry| &entry.worktree_path,
        |entry| entry.branch.as_deref().into_iter().collect(),
        "worktree",
        &name,
    )?;
    let mut question = format!(
        "Remove the worktree at {} of project {name}",
        entry.worktree_path
    );
    let losing = if entry.dirty {
        ", losing its uncommitted changes"
    } else {
        ""
    };
    // The manager's listing records who made the branch of no worktree it
    // offers, so dux cannot tell whether it created one: it is kept.
    let delete = branch == BranchOnRemoval::Delete;
    let comma = if entry.dirty { "," } else { "" };
    let _ = match (&entry.branch, branch) {
        (None, _) => write!(question, ", which is on no branch{losing}"),
        (Some(kept), BranchOnRemoval::Keep) => {
            write!(question, "{losing}{comma} and keep its branch {kept}")
        }
        (Some(kept), BranchOnRemoval::IfDuxCreatedIt) => write!(
            question,
            "{losing}{comma} and keep its branch {kept} (--delete-branch deletes the branch too)"
        ),
        (Some(deleted), BranchOnRemoval::Delete) => {
            write!(question, "{losing}{comma} and delete its branch {deleted}")
        }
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
            .server_error(&reply)
            .unwrap_or_else(|| client.refusal(&reply)));
    }
    let removed: Removed = client.parse(&reply)?;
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
                    folder.origin().to_string(),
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
        LeftoverBranches::Deletable if entry.dux_created() => entry.branches.clone(),
        LeftoverBranches::Deletable => Vec::new(),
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
    // A folder already gone leaves only its record and its branches to clear.
    let (mut question, its_branch) = if entry.folder_present {
        (
            format!(
                "Delete the left-over folder at {} of project {name}",
                entry.path
            ),
            " and its branch",
        )
    } else {
        (
            format!(
                "Clear the left-over folder at {} of project {name}, which is already gone from \
                 disk",
                entry.path
            ),
            ", and delete its branch",
        )
    };
    let kept: Vec<&str> = entry
        .branches
        .iter()
        .filter(|branch| !deleted.contains(branch))
        .map(String::as_str)
        .collect();
    let not_created = entry.not_created_by_dux();
    let _ = match deleted.as_slice() {
        [] => Ok(()),
        [one] => write!(question, "{its_branch} {one}"),
        many => write!(question, "{its_branch}es {}", many.join(", ")),
    };
    if let (false, Some(not_created)) = (deleted.is_empty(), not_created) {
        let _ = write!(question, ", {not_created}");
    }
    if !kept.is_empty() {
        let _ = write!(question, ", keeping {}", kept.join(", "));
        // Kept only because dux did not create them: say how to delete them.
        if let (LeftoverBranches::Deletable, Some(not_created)) = (branches, not_created) {
            let each = if kept.len() == 1 { "it" } else { "each" };
            let _ = write!(
                question,
                ", {not_created} (name {each} with --delete-branch to delete it too)"
            );
        }
    }
    Ok(LeftoverRemoval {
        question,
        path: format!("/api/v1/projects/{}/leftover-folders/delete", segment(&id)),
        body: json!({ "path": entry.path, "delete_branches": deleted }),
    })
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
            .server_error(&reply)
            .unwrap_or_else(|| client.refusal(&reply)));
    }
    let deleted: Deleted = client.parse(&reply)?;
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
            {"worktree_path":"/wt/app/feat","branch_name":"feat","branch":"feat","dirty":true},
            {"worktree_path":"/wt/app/loose","branch_name":"detached abc1234","branch":null},
            {"worktree_path":"/wt/other/feat-2","branch_name":"feat-2","branch":"feat-2"},
            {"worktree_path":"/wt/app/two","branch_name":"feat-2","branch":"feat-2"}
        ],
        "leftovers":[
            {"path":"/wt/app/old","folder_present":true,"branches":["old","older"],
             "undeletable":[{"name":"held","why":"checked_out","path":"/wt/app/feat"}],
             "branch_provenance":"created","left_by":"agent","offers_delete":true,"in_use":null},
            {"path":"/wt/app/gone","folder_present":false,"branches":["was","were"],
             "undeletable":[],"branch_provenance":null,"left_by":"manager","offers_delete":true},
            {"path":"/wt/app/theirs","folder_present":true,"branches":["mine"],
             "undeletable":[],"branch_provenance":"attached","left_by":"agent","offers_delete":true}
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
            "Remove the worktree at /wt/app/feat of project app, losing its uncommitted changes, \
             and keep its branch feat (--delete-branch deletes the branch too)"
        );
        let kept = worktrees_rm(c, "app", "feat", BranchOnRemoval::Keep).unwrap();
        assert_eq!(
            kept.question,
            "Remove the worktree at /wt/app/feat of project app, losing its uncommitted changes, \
             and keep its branch feat"
        );
        assert_eq!(
            kept.path,
            "/api/v1/projects/p1/worktrees?path=%2Fwt%2Fapp%2Ffeat&delete_branch=false"
        );
        let deleted = worktrees_rm(c, "app", "/wt/app/feat/", BranchOnRemoval::Delete).unwrap();
        assert_eq!(
            deleted.question,
            "Remove the worktree at /wt/app/feat of project app, losing its uncommitted changes, \
             and delete its branch feat"
        );
        let clean = worktrees_rm(c, "app", "/wt/app/two", BranchOnRemoval::IfDuxCreatedIt).unwrap();
        assert_eq!(
            clean.question,
            "Remove the worktree at /wt/app/two of project app and keep its branch feat-2 \
             (--delete-branch deletes the branch too)"
        );
        assert!(
            deleted.path.ends_with("&delete_branch=true"),
            "{}",
            deleted.path
        );
        let loose = worktrees_rm(c, "app", "loose", BranchOnRemoval::Delete).unwrap();
        assert_eq!(
            loose.question,
            "Remove the worktree at /wt/app/loose of project app, which is on no branch"
        );
        assert!(
            loose.path.ends_with("&delete_branch=false"),
            "{}",
            loose.path
        );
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
                Reply::json(
                    409,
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
            "created by dux",
            "held (it is checked out at /wt/app/feat)",
        ] {
            assert!(row.contains(cell), "{cell}: {table}");
        }
        for (line, origin) in [(2, "not recorded"), (3, "existed before its agent")] {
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
            "Delete the left-over folder at /wt/app/old of project app, keeping old, older"
        );
        assert_eq!(
            none.body,
            json!({ "path": "/wt/app/old", "delete_branches": [] })
        );
        let all = leftovers_rm(c, "app", "/wt/app/old", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            all.question,
            "Delete the left-over folder at /wt/app/old of project app and its branches old, older"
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
            "Delete the left-over folder at /wt/app/old of project app and its branch older, \
             keeping old"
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
            &LeftoverBranches::Named(vec!["was".to_string()]),
        )
        .unwrap();
        assert_eq!(
            gone.question,
            "Clear the left-over folder at /wt/app/gone of project app, which is already gone \
             from disk, and delete its branch was, whose origin dux does not know, keeping were"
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
            "Delete the left-over folder at /wt/app/theirs of project app, keeping mine, which \
             dux did not create (name it with --delete-branch to delete it too)"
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
            "Delete the left-over folder at /wt/app/theirs of project app and its branch mine, \
             which dux did not create"
        );
        assert_eq!(
            named.body,
            json!({ "path": "/wt/app/theirs", "delete_branches": ["mine"] })
        );
        let unrecorded = leftovers_rm(c, "app", "gone", &LeftoverBranches::Deletable).unwrap();
        assert_eq!(
            unrecorded.question,
            "Clear the left-over folder at /wt/app/gone of project app, which is already gone \
             from disk, keeping was, were, whose origin dux does not know (name each with \
             --delete-branch to delete it too)"
        );
        assert_eq!(changes(&dux), Vec::new());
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
}
