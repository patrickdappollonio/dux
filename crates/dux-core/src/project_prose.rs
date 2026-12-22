//! The bodies of the "delete project?" and "remove project?" confirmations and
//! the status lines that answer them, built once for both surfaces.
//!
//! The browser's `crates/dux-web/web/src/lib/projectConfirm.ts` builds the same
//! sentences, pinned against these by `tests/fixtures/prose_cross_language.json`.

use crate::prose::Prose;
use crate::status_text;
use crate::status_text::StatusText;
use crate::text::count_of;

fn project(prose: Prose, project_name: Option<&str>) -> Prose {
    match project_name {
        Some(name) => prose.quoted(name),
        None => prose.text("this project"),
    }
}

/// The "delete project?" body: the project, every agent in it and the
/// worktrees dux made for them go; the source checkout and the
/// `own_worktrees` worktrees the person made, which agents ran in, stay.
pub fn delete_project_confirm_prose(
    project_name: Option<&str>,
    agent_count: usize,
    own_worktrees: usize,
) -> Prose {
    let lead = project(Prose::new().text("This deletes "), project_name);
    let removed = agent_count.saturating_sub(own_worktrees);
    let lead = match (agent_count, removed) {
        (0, _) => lead,
        (agents, 0) => lead.text(format!(" and its {}", count_of(agents, "agent"))),
        (agents, removed) => {
            let worktrees = match (own_worktrees, agents) {
                (0, 1) => "its worktree".to_string(),
                (0, _) => "their worktrees".to_string(),
                _ => count_of(removed, "worktree"),
            };
            lead.text(format!(
                ", its {}, and {worktrees} on disk",
                count_of(agents, "agent")
            ))
        }
    };
    let kept = match own_worktrees {
        0 => "The source checkout is kept.".to_string(),
        1 => "The source checkout and the worktree you made are kept.".to_string(),
        own => format!("The source checkout and the {own} worktrees you made are kept."),
    };
    lead.text(format!(" from dux. This is irreversible. {kept}"))
}

/// How many of the agents of project `project_id` run in a worktree the
/// person made, which deleting the project keeps.
pub fn own_worktree_count(sessions: &[crate::model::AgentSession], project_id: &str) -> usize {
    sessions
        .iter()
        .filter(|session| session.project_id() == Some(project_id))
        .filter(|session| match session.workspace.folder_removal_right() {
            crate::model::FolderRemovalRight::ExternalWorktree { .. } => true,
            crate::model::FolderRemovalRight::NotAFolder
            | crate::model::FolderRemovalRight::ChosenByUser { .. }
            | crate::model::FolderRemovalRight::CreatedByDux { .. } => false,
        })
        .count()
}

/// The record-only removal: the project leaves dux, any agents it still holds
/// leave with it, and every worktree stays on disk.
pub fn remove_project_confirm_prose(project_name: Option<&str>, agent_count: usize) -> Prose {
    let lead = project(Prose::new().text("This removes "), project_name);
    let lead = if agent_count > 0 {
        lead.text(format!(
            " and deletes its {}",
            count_of(agent_count, "agent")
        ))
    } else {
        lead
    };
    lead.text(" from dux. Worktrees on disk are kept.")
}

/// The status line after the "delete project?" confirmation is dismissed:
/// nothing was deleted, and the agents and worktrees it would have taken are named.
pub fn delete_project_cancelled_message(project_name: &str, agent_count: usize) -> StatusText {
    let kept = match agent_count {
        0 => String::new(),
        1 => ": its agent and its worktree are still here".to_string(),
        n => format!(": its {n} agents and their worktrees are still here"),
    };
    status_text![
        "Cancelled deleting project ",
        q(project_name),
        ". Nothing was deleted",
        kept,
        "."
    ]
}

/// The status line after the "remove project?" confirmation is dismissed.
pub fn remove_project_cancelled_message(project_name: &str) -> StatusText {
    status_text![
        "Cancelled removing project ",
        q(project_name),
        ". Nothing was removed."
    ]
}

/// What a confirmed delete or remove says when its project vanished while the
/// dialog was up. `verb` is the act that had nothing left to act on.
pub fn project_gone_message(project_name: &str, verb: ProjectGoneVerb) -> StatusText {
    let verb = match verb {
        ProjectGoneVerb::Delete => "delete",
        ProjectGoneVerb::Remove => "remove",
    };
    status_text![
        "Project ",
        q(project_name),
        format!(" is gone, so there was nothing to {verb}.")
    ]
}

/// The status line when a confirm arrives after the project gained agents the
/// dialog never showed: nothing was done, the count is restated, and the user is asked again.
pub fn project_gained_agents_message(
    project_name: &str,
    agent_count: usize,
    verb: ProjectGoneVerb,
) -> StatusText {
    let (done, act) = match verb {
        ProjectGoneVerb::Delete => ("deleted", "delete"),
        ProjectGoneVerb::Remove => ("removed", "remove"),
    };
    let them = if agent_count == 1 { "it" } else { "them" };
    status_text![
        "Project ",
        q(project_name),
        format!(
            " gained an agent while the dialog was open, so nothing was {done}. It now has \
             {}; confirm again to {act} {them}.",
            count_of(agent_count, "agent")
        )
    ]
}

/// Which confirmed act found its project gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectGoneVerb {
    /// Deleting the project, its agents' worktrees included.
    Delete,
    /// Removing the project from the workspace.
    Remove,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delete_body_names_the_cascade_only_when_there_is_one() {
        assert_eq!(
            delete_project_confirm_prose(Some("dux"), 0, 0).plain(),
            "This deletes \"dux\" from dux. This is irreversible. The source checkout is kept."
        );
        assert_eq!(
            delete_project_confirm_prose(Some("dux"), 2, 0).plain(),
            "This deletes \"dux\", its 2 agents, and their worktrees on disk from dux. This is \
             irreversible. The source checkout is kept."
        );
    }

    /// With agents in worktrees the person made, the body counts only the
    /// worktrees that go, and says the person's own stay.
    #[test]
    fn the_delete_body_counts_the_worktrees_that_go_and_keeps_the_persons_own() {
        assert_eq!(
            delete_project_confirm_prose(Some("dux"), 3, 1).plain(),
            "This deletes \"dux\", its 3 agents, and 2 worktrees on disk from dux. This is \
             irreversible. The source checkout and the worktree you made are kept."
        );
        assert_eq!(
            delete_project_confirm_prose(Some("dux"), 2, 1).plain(),
            "This deletes \"dux\", its 2 agents, and 1 worktree on disk from dux. This is \
             irreversible. The source checkout and the worktree you made are kept."
        );
        assert_eq!(
            delete_project_confirm_prose(Some("dux"), 2, 2).plain(),
            "This deletes \"dux\" and its 2 agents from dux. This is irreversible. The source \
             checkout and the 2 worktrees you made are kept."
        );
    }

    /// Only an agent of the project in a worktree the person made is counted.
    #[test]
    fn the_persons_own_worktrees_of_a_project_are_counted() {
        use crate::engine::test_support::{sample_session, sample_standalone_session};
        let mut external = sample_session("x1", "p1", "mine");
        external.workspace =
            crate::model::AgentWorkspace::External(crate::model::ExternalWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "mine".to_string(),
                initial_branch: "mine".to_string(),
                worktree_path: "/elsewhere/mine".to_string(),
            });
        let mut other_project = external.clone();
        other_project.id = "x2".to_string();
        if let crate::model::AgentWorkspace::External(workspace) = &mut other_project.workspace {
            workspace.project_id = "p2".to_string();
        }
        let sessions = vec![
            sample_session("s1", "p1", "feat"),
            sample_standalone_session("sa1", "/notes"),
            external,
            other_project,
        ];
        assert_eq!(own_worktree_count(&sessions, "p1"), 1);
        assert_eq!(own_worktree_count(&sessions, "p3"), 0);
    }

    #[test]
    fn the_gained_agents_line_names_the_new_count_and_asks_again() {
        assert_eq!(
            project_gained_agents_message("dux", 1, ProjectGoneVerb::Delete).message(),
            "Project \"dux\" gained an agent while the dialog was open, so nothing was \
             deleted. It now has 1 agent; confirm again to delete it."
        );
        assert_eq!(
            project_gained_agents_message("dux", 3, ProjectGoneVerb::Remove).message(),
            "Project \"dux\" gained an agent while the dialog was open, so nothing was \
             removed. It now has 3 agents; confirm again to remove them."
        );
    }

    #[test]
    fn the_remove_body_keeps_the_worktrees() {
        assert_eq!(
            remove_project_confirm_prose(Some("dux"), 1).plain(),
            "This removes \"dux\" and deletes its 1 agent from dux. Worktrees on disk are kept."
        );
        assert_eq!(
            remove_project_confirm_prose(None, 0).plain(),
            "This removes this project from dux. Worktrees on disk are kept."
        );
    }

    /// The cancel and gone lines carry the project as a name part, so the web
    /// can chip it, while their plain spelling is the terminal UI's sentence
    /// byte for byte.
    #[test]
    fn the_cancel_and_gone_lines_carry_the_project_as_a_part() {
        use crate::prose::ProseSegment;
        let cases = [
            (
                delete_project_cancelled_message("dux", 0),
                "Cancelled deleting project \"dux\". Nothing was deleted.",
            ),
            (
                delete_project_cancelled_message("dux", 1),
                "Cancelled deleting project \"dux\". Nothing was deleted: its agent and its \
                 worktree are still here.",
            ),
            (
                delete_project_cancelled_message("dux", 3),
                "Cancelled deleting project \"dux\". Nothing was deleted: its 3 agents and their \
                 worktrees are still here.",
            ),
            (
                remove_project_cancelled_message("dux"),
                "Cancelled removing project \"dux\". Nothing was removed.",
            ),
            (
                project_gone_message("dux", ProjectGoneVerb::Delete),
                "Project \"dux\" is gone, so there was nothing to delete.",
            ),
            (
                project_gone_message("dux", ProjectGoneVerb::Remove),
                "Project \"dux\" is gone, so there was nothing to remove.",
            ),
        ];
        for (status, plain) in cases {
            assert_eq!(status.message(), plain);
            let names: Vec<&ProseSegment> = status
                .segments()
                .expect("built from parts")
                .iter()
                .filter(|segment| matches!(segment, ProseSegment::Name { .. }))
                .collect();
            assert_eq!(
                names,
                [&ProseSegment::Name {
                    name: "dux".to_string(),
                    quoted: true
                }],
                "exactly the project is a name in {plain}"
            );
        }
    }
}
