//! What the delete-agent dialog says when git could not count the commits its
//! branch box would destroy, built once as prose for both surfaces. The browser's
//! `lib/deleteAgent.ts` builds the same segments, pinned by the shared fixture.

use crate::branch_history::BranchOrigin;
use crate::prose::Prose;

/// The sentence saying the unpushed commits on `branches` could not be
/// counted, with git's `reason`. Two branches (a drifted agent) take the plural.
pub fn unpushed_count_failure_prose(branches: &[&str], reason: &str) -> Prose {
    let mut prose = Prose::new().text("dux could not count the unpushed commits on ");
    for (index, branch) in branches.iter().enumerate() {
        if index > 0 {
            prose.push_text(" and ");
        }
        prose.push_name(*branch);
    }
    prose.push_text(format!(" ({reason}); "));
    prose.text(if branches.len() > 1 {
        "check them before deleting them."
    } else {
        "check it before deleting it."
    })
}

/// What git answered about the commits a box would delete: a count and whether
/// the repository has anything to have pushed them to, or why it could not count.
pub type UnpushedAnswer = Result<crate::git::UnpushedCommits, String>;

/// What git answered about the agent's worktree: how many files in it are not
/// committed, or why they were not counted.
pub type UncommittedAnswer = Result<u32, NotCounted>;

/// Why the files in an agent's worktree were not counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotCounted {
    /// git could not count them, for this reason.
    Failed(String),
    /// dux does not look in the folder there.
    NotLooked(NotLooked),
}

impl From<String> for NotCounted {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

/// The folder at an agent's worktree that dux does not look in, and why.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NotLooked {
    /// The folder's path, the home folder shortened.
    pub folder: String,
    /// Why dux does not look there.
    pub why: Unlooked,
}

/// Why dux does not look in the folder at an agent's worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unlooked {
    /// It cannot confirm the folder there is the one it made.
    Replaced,
    /// It could not read its record of the agent's worktree.
    RecordUnread,
}

/// The line under a ticked worktree box when dux does not look in the folder there.
pub fn worktree_unlooked_prose(unlooked: &NotLooked) -> Prose {
    let lead = Prose::new()
        .text("dux does not look in the folder at ")
        .name(unlooked.folder.as_str());
    match unlooked.why {
        Unlooked::Replaced => lead.text(
            " because it cannot confirm it is the one it made, and deleting the agent leaves \
             that folder as it is.",
        ),
        Unlooked::RecordUnread => {
            lead.text(" while it cannot read its record of this agent's worktree.")
        }
    }
}

/// What the worktree box says while the dialog is still asking git about the
/// files in `agent`'s worktree.
pub fn worktree_files_checking_prose(agent: &str) -> Prose {
    Prose::new()
        .text("Looking for uncommitted files in ")
        .name(agent)
        .text("\u{2026}")
}

/// The warning under a ticked worktree box: how many files in `agent`'s
/// worktree are not committed and go with it, or that git could not look. `None`
/// when every file is committed (or the folder is already gone).
pub fn worktree_files_prose(agent: &str, answer: &UncommittedAnswer) -> Option<Prose> {
    let count = match answer {
        Ok(0) => return None,
        Ok(count) => *count,
        Err(NotCounted::Failed(reason)) => {
            return Some(
                Prose::new()
                    .text("dux could not look for uncommitted files in ")
                    .name(agent)
                    .text(format!(" ({reason}); check it before deleting it.")),
            );
        }
        Err(NotCounted::NotLooked(unlooked)) => return Some(worktree_unlooked_prose(unlooked)),
    };
    let (lead, verb) = if count == 1 {
        ("1 file in ".to_string(), " isn't")
    } else {
        (format!("{count} files in "), " aren't")
    };
    Some(
        Prose::new()
            .text(lead)
            .name(agent)
            .text(format!("{verb} committed and will be deleted.")),
    )
}

/// `[a]`, `[a] and [b]`, `[a], [b] and [c]` with `joiner` before the last.
fn push_list(prose: &mut Prose, names: &[&str], joiner: &str) {
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            prose.push_text(if index + 1 == names.len() {
                joiner
            } else {
                ", "
            });
        }
        prose.push_name(*name);
    }
}

/// The first box's label.
pub fn current_branch_label_prose(branch: &str) -> Prose {
    Prose::new().text("Also delete the branch ").name(branch)
}

/// The second box's label, naming every branch a tick deletes.
pub fn other_branches_label_prose(branches: &[&str]) -> Prose {
    let mut prose = Prose::new().text(if branches.len() == 1 {
        "Also delete the other branch this agent was on: "
    } else {
        "Also delete the other branches this agent was on: "
    });
    push_list(&mut prose, branches, " and ");
    prose
}

/// Whether a delete-dialog box shows ticked, which decides whether its warning
/// says what unticking leaves and what a delete loses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxState {
    /// Ticked: the branches go.
    Ticked,
    /// Unticked: the branches stay.
    Unticked,
}

/// What deleting `branches` (every box ticked right now) loses: their commits on
/// no remote and no local branch that stays, as git counted them, or why it could
/// not count. `None` when git counted no such commit.
pub fn branch_loss_prose(branches: &[&str], lost: &UnpushedAnswer) -> Option<Prose> {
    let answer = match lost {
        Ok(answer) => *answer,
        Err(reason) => return Some(unpushed_count_failure_prose(branches, reason)),
    };
    let lost = match answer.count {
        0 => return None,
        1 => "loses 1 commit that is".to_string(),
        count => format!("loses {count} commits that are"),
    };
    let (nowhere, tail) = if answer.has_remote_refs {
        ("on no remote and no branch that stays", "")
    } else {
        (
            "on no branch that stays",
            ", and this repository has no remote",
        )
    };
    let mut prose = Prose::new().text("Deleting ");
    push_list(&mut prose, branches, " and ");
    Some(prose.text(format!(" {lost} {nowhere}{tail}.")))
}

fn push_sentence(prose: &mut Prose, sentence: Prose) {
    if !prose.is_empty() {
        prose.push_text(" ");
    }
    *prose = std::mem::take(prose).then(sentence);
}

/// The warning under the first box, `None` for a branch dux can prove is its
/// own.
pub fn current_branch_warning_prose(origin: BranchOrigin) -> Option<Prose> {
    let why = match origin {
        BranchOrigin::Dux => return None,
        BranchOrigin::Attached | BranchOrigin::Before => {
            Some("This branch existed before the agent.")
        }
        BranchOrigin::Adopted => Some("This branch came with the worktree this agent adopted."),
        BranchOrigin::NotDux => Some("This branch is not one dux created."),
        BranchOrigin::Unknown => {
            Some("dux cannot tell when this branch was made, so it may not be this agent's.")
        }
        BranchOrigin::After => None,
    };
    why.map(|why| Prose::new().text(why))
}

/// The warning under the second box: who dux cannot vouch for, how much a
/// tick destroys, and what unticking leaves.
pub fn other_branches_warning_prose(others: &[(&str, BranchOrigin)], state: BoxState) -> Prose {
    let mut prose = Prose::new();
    let named = |pick: &dyn Fn(BranchOrigin) -> bool| -> Vec<&str> {
        others
            .iter()
            .filter(|(_, origin)| pick(*origin))
            .map(|(name, _)| *name)
            .collect()
    };
    let before = named(&|o| matches!(o, BranchOrigin::Attached | BranchOrigin::Before));
    if !before.is_empty() {
        let mut sentence = Prose::new();
        push_list(&mut sentence, &before, " and ");
        sentence.push_text(" existed before the agent.");
        push_sentence(&mut prose, sentence);
    }
    let adopted = named(&|o| o == BranchOrigin::Adopted);
    if !adopted.is_empty() {
        let mut sentence = Prose::new();
        push_list(&mut sentence, &adopted, " and ");
        sentence.push_text(" came with the worktree this agent adopted.");
        push_sentence(&mut prose, sentence);
    }
    let not_dux = named(&|o| o == BranchOrigin::NotDux);
    if !not_dux.is_empty() {
        let mut sentence = Prose::new();
        push_list(&mut sentence, &not_dux, " and ");
        sentence.push_text(if not_dux.len() == 1 {
            " is not one dux created."
        } else {
            " are not ones dux created."
        });
        push_sentence(&mut prose, sentence);
    }
    let after = named(&|o| o == BranchOrigin::After);
    if !after.is_empty() {
        let mut sentence = Prose::new().text("dux did not make ");
        push_list(&mut sentence, &after, " or ");
        sentence.push_text(if after.len() == 1 {
            ". It appeared after this agent started, so the agent, or something else working in \
             the repository, may have made it."
        } else {
            ". They appeared after this agent started, so the agent, or something else working in \
             the repository, may have made them."
        });
        push_sentence(&mut prose, sentence);
    }
    let unknown = named(&|o| o == BranchOrigin::Unknown);
    if !unknown.is_empty() {
        let mut sentence = Prose::new().text("dux cannot tell when ");
        push_list(&mut sentence, &unknown, " and ");
        sentence.push_text(if unknown.len() == 1 {
            " was made."
        } else {
            " were made."
        });
        push_sentence(&mut prose, sentence);
    }
    let many = others.len() > 1;
    if state == BoxState::Unticked {
        push_sentence(
            &mut prose,
            Prose::new().text(if many {
                "Unticked, they stay as ordinary branches."
            } else {
                "Unticked, it stays as an ordinary branch."
            }),
        );
    }
    prose
}

/// What the branch boxes say while the dialog is still asking git about them.
pub fn branches_checking_prose() -> Prose {
    Prose::new().text("Looking for unpushed work on the branches\u{2026}")
}

/// Why git could not count what each box (`[first, second]`) would lose, or
/// `None` for a box it counted or that is not offered. A box with a reason is
/// drawn disabled and unticked and sent as a failed check, so its branches are kept.
pub fn box_count_failures<'a>(
    current_lost: Option<&'a UnpushedAnswer>,
    others_lost: Option<&'a UnpushedAnswer>,
    both_lost: &'a UnpushedAnswer,
) -> [Option<&'a str>; 2] {
    let failed = |answer: &'a UnpushedAnswer| answer.as_ref().err().map(String::as_str);
    let both = failed(both_lost).filter(|_| current_lost.is_some() && others_lost.is_some());
    [
        current_lost.and_then(|lost| failed(lost).or(both)),
        others_lost.and_then(|lost| failed(lost).or(both)),
    ]
}

/// The branch check's answer, as both dialogs show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchesChecked {
    /// The sentence.
    pub prose: Prose,
    /// Whether the count the sentence was made from is not zero, which is
    /// what both dialogs warn on.
    pub loses_commits: bool,
}

/// What git answered about the branches the boxes offer (`current` and
/// `others`), said before anything is ticked: whether deleting them would lose
/// work that exists nowhere else. `None` when no box offers a branch.
///
/// # Errors
///
/// The sentence saying git could not count the commits.
pub fn branches_checked_prose(
    current: Option<&str>,
    current_lost: &UnpushedAnswer,
    others: &[&str],
    others_lost: &UnpushedAnswer,
    both_lost: &UnpushedAnswer,
) -> Result<Option<BranchesChecked>, Prose> {
    let offered: Vec<&str> = current.into_iter().chain(others.iter().copied()).collect();
    if offered.is_empty() {
        return Ok(None);
    }
    let [current_failed, others_failed] = box_count_failures(
        current.map(|_| current_lost),
        (!others.is_empty()).then_some(others_lost),
        both_lost,
    );
    if let Some(reason) = current_failed.or(others_failed) {
        let uncounted: Vec<&str> = current
            .filter(|_| current_failed.is_some())
            .into_iter()
            .chain(others.iter().copied().filter(|_| others_failed.is_some()))
            .collect();
        return Err(unpushed_count_failure_prose(&uncounted, reason));
    }
    let lost = match (current, others.is_empty()) {
        (Some(_), false) => both_lost,
        (Some(_), true) => current_lost,
        (None, _) => others_lost,
    };
    let answer = match lost {
        Ok(answer) => *answer,
        Err(reason) => return Err(unpushed_count_failure_prose(&offered, reason)),
    };
    let no_remote = !answer.has_remote_refs;
    if answer.count == 0 {
        let mut prose = Prose::new().text(if no_remote {
            "Everything on "
        } else {
            "No unpushed work on "
        });
        match (offered.len(), no_remote) {
            (1 | 2, _) => push_list(
                &mut prose,
                &offered,
                if no_remote { " and " } else { " or " },
            ),
            (many, true) => prose.push_text(format!("the {many} branches")),
            (many, false) => prose.push_text(format!("any of the {many} branches")),
        }
        prose.push_text(if no_remote {
            " is also on another branch, and this repository has no remote."
        } else {
            "."
        });
        return Ok(Some(BranchesChecked {
            prose,
            loses_commits: false,
        }));
    }
    let holds = |lost: &UnpushedAnswer| matches!(lost, Ok(lost) if lost.count > 0);
    let mut holding: Vec<&str> = current
        .filter(|_| holds(current_lost))
        .into_iter()
        .chain(others.iter().copied().filter(|_| holds(others_lost)))
        .collect();
    if holding.is_empty() {
        holding = offered;
    }
    let one = answer.count == 1;
    let mut prose = Prose::new().text(if one {
        "1 commit on ".to_string()
    } else {
        format!("{} commits on ", answer.count)
    });
    if holding.len() > 2 {
        prose.push_text(format!("{} branches", holding.len()));
    } else {
        push_list(&mut prose, &holding, " and ");
    }
    prose.push_text(match (no_remote, one) {
        (false, true) => " isn't pushed anywhere.",
        (false, false) => " aren't pushed anywhere.",
        (true, true) => " is on no other branch, and this repository has no remote.",
        (true, false) => " are on no other branch, and this repository has no remote.",
    });
    Ok(Some(BranchesChecked {
        prose,
        loses_commits: true,
    }))
}

/// What the branch boxes say when git could not be asked about them.
pub fn branches_check_failed_prose(reason: &str) -> Prose {
    Prose::new().text(format!(
        "dux could not check the branches ({reason}), so they will be kept."
    ))
}

/// What the branch boxes say when git answered about every branch but the one
/// the worktree is on, which is the only one kept on that account.
pub fn current_branch_check_failed_prose(branch: &str, reason: &str) -> Prose {
    Prose::new()
        .text("dux could not check ")
        .name(branch)
        .text(format!(" ({reason}), so it will be kept."))
}

/// The line naming branches the agent was on that are the project's own,
/// which no box offers and dux never deletes.
pub fn protected_branches_prose(branches: &[&str]) -> Prose {
    let mut prose = Prose::new();
    push_list(&mut prose, branches, " and ");
    prose.text(if branches.len() == 1 {
        " is the project's own branch, so dux keeps it."
    } else {
        " are the project's own branches, so dux keeps them."
    })
}

/// The folder box's label for an agent whose folder dux created, naming the
/// folder a tick deletes.
pub fn folder_box_label_prose(folder_label: &str) -> Prose {
    Prose::new()
        .text("Also delete its folder ")
        .name(folder_label)
}

/// What the delete dialog says in place of the folder box when another agent
/// uses the folder dux created: the folder stays.
pub fn folder_kept_for_agent_prose(folder_label: &str, agent: &str) -> Prose {
    Prose::new()
        .text("Its folder ")
        .name(folder_label)
        .text(" stays, because agent ")
        .name(agent)
        .text(" also uses it.")
}

/// What the delete dialog of an agent in a worktree the person made says of
/// it: the worktree and its branch both stay. With no branch checked out,
/// only the worktree is named.
pub fn persons_worktree_stays_prose(worktree_label: &str, branch: &str) -> Prose {
    let lead = Prose::new().text("Its worktree ").name(worktree_label);
    if branch.is_empty() {
        return lead.text(" stays as it is: you made it, and dux never removes it.");
    }
    lead.text(" and its branch ")
        .name(branch)
        .text(" stay as they are: you made them, and dux never removes either.")
}

/// The warning under a ticked folder box: how many files go with the folder dux
/// created, or that dux could not count them. `None` for an empty or missing folder,
/// which loses nothing.
pub fn folder_files_prose(files: &crate::agent_folders::FolderFiles) -> Option<Prose> {
    match files {
        crate::agent_folders::FolderFiles::Counted { count: 0 }
        | crate::agent_folders::FolderFiles::Missing => None,
        crate::agent_folders::FolderFiles::Counted { count: 1 } => {
            Some(Prose::new().text("The folder holds 1 file. It will be deleted with the folder."))
        }
        crate::agent_folders::FolderFiles::Counted { count } => Some(Prose::new().text(format!(
            "The folder holds {count} files. They will be deleted with it."
        ))),
        crate::agent_folders::FolderFiles::Unreadable => Some(Prose::new().text(
            "dux could not count the files in the folder. Everything in it will be deleted \
             with it.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_offered_branch_leaves_nothing_to_say() {
        let none = Ok(crate::git::UnpushedCommits {
            count: 0,
            has_remote_refs: true,
        });
        assert!(matches!(
            branches_checked_prose(None, &none, &[], &none, &none),
            Ok(None)
        ));
    }
}
