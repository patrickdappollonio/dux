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

/// How many paths a sentence names before it counts the rest.
const PATHS_NAMED: usize = 3;

/// `paths`, home-shortened, as names in a list: `A`, `A and B`, `A, B and C`,
/// or past [`PATHS_NAMED`] the first ones and `and N more`.
pub fn listed_paths(paths: &[String]) -> Prose {
    let shown: Vec<String> = paths
        .iter()
        .take(PATHS_NAMED)
        .map(|path| crate::home_path::shorten_home(std::path::Path::new(path)))
        .collect();
    let more = paths.len().saturating_sub(PATHS_NAMED);
    let mut prose = Prose::new();
    for (index, path) in shown.iter().enumerate() {
        let last_named = index + 1 == shown.len();
        if index > 0 {
            prose = prose.text(if last_named && more == 0 {
                " and "
            } else {
                ", "
            });
        }
        prose = prose.name(path.clone());
    }
    if more > 0 {
        prose = prose.text(format!(" and {more} more"));
    }
    prose
}

/// What deleting a project does with its agents' worktrees, as dux's records
/// have them, each worktree once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectWorktrees {
    /// The worktrees dux made that the delete removes.
    pub removed: Vec<String>,
    /// The worktrees dux made that the delete keeps, as a worktree the person
    /// made is inside each.
    pub holding: Vec<String>,
    /// The worktrees the person made that agents of the project run in.
    pub persons: Vec<String>,
    /// The worktrees dux made that the delete keeps, as another worktree no
    /// agent of the project runs in is inside each, which git lists or whose
    /// git file is there; see [`Self::asking_git`].
    pub holding_others: Vec<String>,
}

impl ProjectWorktrees {
    /// What deleting project `project_id` does with the worktrees of its agents in `sessions`.
    pub fn of(sessions: &[crate::model::AgentSession], project_id: &str) -> Self {
        fn push_once(paths: &mut Vec<String>, path: &str) {
            if !paths.iter().any(|known| known == path) {
                paths.push(path.to_string());
            }
        }
        let agents: Vec<&crate::model::AgentSession> = sessions
            .iter()
            .filter(|session| session.project_id() == Some(project_id))
            .collect();
        let mut worktrees = Self::default();
        for path in agents
            .iter()
            .filter_map(|session| session.workspace.persons_worktree())
        {
            push_once(&mut worktrees.persons, path);
        }
        for path in agents
            .iter()
            .filter_map(|session| session.workspace.managed_worktree())
        {
            if worktrees.persons_inside(path).is_some() {
                push_once(&mut worktrees.holding, path);
            } else {
                push_once(&mut worktrees.removed, path);
            }
        }
        worktrees
    }

    /// The worktree the person made inside `worktree`, one dux made, when one is.
    pub fn persons_inside(&self, worktree: &str) -> Option<&str> {
        self.persons
            .iter()
            .find(|persons| {
                crate::worktree_ops::folder_contains(
                    std::path::Path::new(worktree),
                    std::path::Path::new(persons.as_str()),
                )
            })
            .map(String::as_str)
    }

    /// `self`, with each worktree it would remove that holds another worktree
    /// moved to [`Self::holding_others`]: git's list of the repository at
    /// `repo` is asked, then the folder itself, as the delete asks right
    /// before it removes. Blocking: runs git and walks each folder.
    #[must_use]
    pub fn asking_git(mut self, repo: &std::path::Path) -> Self {
        let _limit = crate::git::reads_limited_to(crate::branch_history::PROJECT_DELETE_LIMIT);
        let (holding, removed) =
            std::mem::take(&mut self.removed)
                .into_iter()
                .partition(|worktree| {
                    crate::leftover_folders::worktree_inside(
                        std::path::Path::new(worktree),
                        Some(repo),
                        crate::leftover_folders::OwnGitFile::IsItself,
                    )
                    .is_some()
                });
        self.removed = removed;
        self.holding_others = holding;
        self
    }

    /// Whether the delete removes `worktree`.
    pub fn removes(&self, worktree: &str) -> bool {
        self.removed.iter().any(|removed| removed == worktree)
    }

    /// Whether the delete keeps any worktree an agent of the project runs in.
    fn keeps_any(&self) -> bool {
        !self.holding.is_empty() || !self.persons.is_empty() || !self.holding_others.is_empty()
    }
}

/// What a project delete says of the worktrees the person made, which stay:
/// `<article>worktree you made at <path> stays as it is`, where `article` is
/// `The ` at the start of a sentence and `the ` inside one.
pub fn persons_worktrees_stay_prose(persons: &[String], article: &str) -> Prose {
    let (noun, verb) = match persons {
        [] => return Prose::new(),
        [_] => ("worktree", " stays as it is"),
        _ => ("worktrees", " stay as they are"),
    };
    Prose::new()
        .text(format!("{article}{noun} you made at "))
        .then(listed_paths(persons))
        .text(verb)
}

/// The first sentences of the "delete project?" dialog: what goes from dux,
/// and that the source checkout stays. The worktrees are named elsewhere in
/// the dialog whenever one stays; with `worktrees` `None`, git has not
/// answered, so no worktree is claimed.
pub fn delete_project_description_prose(
    project_name: Option<&str>,
    agent_count: usize,
    worktrees: Option<&ProjectWorktrees>,
) -> Prose {
    let lead = project(Prose::new().text("This deletes "), project_name);
    let agents = count_of(agent_count, "agent");
    let all_go =
        worktrees.is_some_and(|worktrees| !worktrees.removed.is_empty() && !worktrees.keeps_any());
    let lead = match (agent_count, all_go) {
        (0, _) => lead,
        (_, false) => lead.text(format!(" and its {agents}")),
        (1, true) => lead.text(format!(", its {agents}, and its worktree on disk")),
        (_, true) => lead.text(format!(", its {agents}, and their worktrees on disk")),
    };
    lead.text(" from dux. This is irreversible. The source checkout is kept.")
}

/// What the "delete project?" dialog says while git has not said which
/// worktrees the delete removes and which commits go with them.
pub fn delete_project_asking_git_prose() -> Prose {
    Prose::new().text(
        "Asking git which worktrees this delete removes and which commits go with them\u{2026}",
    )
}

/// Why the "delete project?" dialog does not take a confirm yet: git has not
/// said which worktrees go and which commits with them.
pub fn delete_project_still_asking_prose() -> Prose {
    Prose::new().text(
        "dux is still asking git which worktrees this delete removes and which commits go \
         with them; confirm once it has answered.",
    )
}

/// What the "delete project?" dialog says when it could not learn which
/// worktrees the delete removes and which commits go with them; each surface
/// says why after it, and offers to ask again.
pub fn delete_project_plan_failed_prose() -> Prose {
    Prose::new().text(
        "dux could not ask git which worktrees this delete removes and which commits go with \
         them.",
    )
}

/// What a project delete loses in commits with `agent`'s branches: the
/// commits on no branch that stays and no remote, as git counted them, or why
/// dux could not count them. `None` when git counted none.
pub fn project_lost_commits_prose(
    agent: &str,
    lost: &crate::delete_agent_prose::UnpushedAnswer,
) -> Option<Prose> {
    let answer = match lost {
        Ok(answer) => *answer,
        Err(reason) => {
            return Some(
                Prose::new()
                    .text("dux could not count the commits in ")
                    .name(agent)
                    .text(format!(
                        " that are on no branch that stays ({reason}); check its branches before \
                         deleting the project."
                    )),
            );
        }
    };
    let (lead, verb) = match answer.count {
        0 => return None,
        1 => ("1 commit in ".to_string(), " is"),
        count => (format!("{count} commits in "), " are"),
    };
    let tail = if answer.has_remote_refs {
        " on no branch that stays and on no remote, and will be deleted."
    } else {
        " on no branch that stays and will be deleted; this repository has no remote."
    };
    Some(
        Prose::new()
            .text(lead)
            .name(agent)
            .text(format!("{verb}{tail}")),
    )
}

/// The terminal UI's list of the worktrees a project delete keeps, one entry
/// each: the worktree, home-shortened, and why it stays.
pub fn delete_project_kept_entries(worktrees: &ProjectWorktrees) -> Vec<Prose> {
    let entry = |path: &String, why: &str| {
        Prose::new()
            .name(crate::home_path::shorten_home(std::path::Path::new(path)))
            .text(why)
    };
    let mut entries: Vec<Prose> = Vec::new();
    entries.extend(
        worktrees
            .persons
            .iter()
            .map(|path| entry(path, ", which you made")),
    );
    entries.extend(
        worktrees
            .holding
            .iter()
            .map(|path| entry(path, ", which holds one you made")),
    );
    entries.extend(
        worktrees
            .holding_others
            .iter()
            .map(|path| entry(path, ", which holds another worktree")),
    );
    entries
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

    fn paths(paths: &[&str]) -> Vec<String> {
        paths.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_delete_description_names_the_worktrees_only_when_all_of_them_go() {
        let all_go = ProjectWorktrees {
            removed: paths(&["/w/a", "/w/b"]),
            ..ProjectWorktrees::default()
        };
        let one_stays = ProjectWorktrees {
            persons: paths(&["/mine/x"]),
            ..all_go.clone()
        };
        for (agents, worktrees, said) in [
            (0, Some(&all_go), "This deletes \"dux\" from dux."),
            (
                2,
                Some(&all_go),
                "This deletes \"dux\", its 2 agents, and their worktrees on disk from dux.",
            ),
            (
                1,
                Some(&all_go),
                "This deletes \"dux\", its 1 agent, and its worktree on disk from dux.",
            ),
            (
                3,
                Some(&one_stays),
                "This deletes \"dux\" and its 3 agents from dux.",
            ),
            (2, None, "This deletes \"dux\" and its 2 agents from dux."),
        ] {
            assert_eq!(
                delete_project_description_prose(Some("dux"), agents, worktrees).plain(),
                format!("{said} This is irreversible. The source checkout is kept.")
            );
        }
    }

    /// The kept list names each worktree that stays with why, the person's
    /// own first.
    #[test]
    fn the_kept_list_says_why_each_worktree_stays() {
        let worktrees = ProjectWorktrees {
            removed: paths(&["/w/a"]),
            holding: paths(&["/w/b"]),
            persons: paths(&["/w/b/mine", "/m/2"]),
            holding_others: paths(&["/w/c"]),
        };
        let entries: Vec<String> = delete_project_kept_entries(&worktrees)
            .iter()
            .map(Prose::plain)
            .collect();
        assert_eq!(
            entries,
            [
                "/w/b/mine, which you made",
                "/m/2, which you made",
                "/w/b, which holds one you made",
                "/w/c, which holds another worktree",
            ]
        );
    }

    /// A worktree dux made that holds another worktree no agent runs in is
    /// kept, which only git knows: asked, the delete's question says so and
    /// counts it among no worktree that goes.
    #[test]
    fn the_delete_question_asks_git_which_worktrees_hold_another() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let git = |args: &[&str]| {
            let out = crate::test_git::fixture_git()
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        std::fs::create_dir_all(&repo).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let (holds, plain) = (tmp.path().join("w/holds"), tmp.path().join("w/plain"));
        for (path, branch) in [(&holds, "holds"), (&plain, "plain")] {
            git(&[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ]);
        }
        git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "inner",
            holds.join("inner").to_str().unwrap(),
        ]);
        let (holds, plain) = (
            holds.to_string_lossy().into_owned(),
            plain.to_string_lossy().into_owned(),
        );
        let worktrees = ProjectWorktrees {
            removed: vec![holds.clone(), plain.clone()],
            ..ProjectWorktrees::default()
        }
        .asking_git(&repo);

        assert_eq!(worktrees.removed, vec![plain.clone()]);
        assert_eq!(worktrees.holding_others, vec![holds.clone()]);
    }

    /// Only a project's own agents count; each worktree is counted once, and
    /// a worktree dux made with one of the person's inside it is kept, not removed.
    #[test]
    fn a_projects_worktrees_are_sorted_by_what_its_delete_does_with_them() {
        use crate::engine::test_support::{sample_session, sample_standalone_session};
        let external = |id: &str, project: &str, path: &str| {
            let mut session = sample_session(id, project, "mine");
            session.workspace =
                crate::model::AgentWorkspace::External(crate::model::ExternalWorkspace {
                    project_id: project.to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "mine".to_string(),
                    initial_branch: "mine".to_string(),
                    worktree_path: path.to_string(),
                });
            session
        };
        let managed = |id: &str, path: &str| {
            let mut session = sample_session(id, "p1", id);
            if let Some(managed) = session.workspace.as_managed_mut() {
                managed.worktree_path = path.to_string();
            }
            session
        };
        let sessions = vec![
            managed("s1", "/w/one"),
            managed("s2", "/w/one"),
            managed("s3", "/w/outer"),
            sample_standalone_session("sa1", "/notes"),
            external("x1", "p1", "/elsewhere/mine"),
            external("x2", "p1", "/elsewhere/mine"),
            external("x3", "p1", "/w/outer/nested"),
            external("x4", "p2", "/elsewhere/other"),
        ];
        assert_eq!(
            ProjectWorktrees::of(&sessions, "p1"),
            ProjectWorktrees {
                removed: paths(&["/w/one"]),
                holding: paths(&["/w/outer"]),
                persons: paths(&["/elsewhere/mine", "/w/outer/nested"]),
                holding_others: Vec::new(),
            }
        );
        assert_eq!(
            ProjectWorktrees::of(&sessions, "p3"),
            ProjectWorktrees::default()
        );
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
