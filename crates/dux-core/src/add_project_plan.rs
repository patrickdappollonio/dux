//! Pure add-project preflight decision and base-branch selection shared by TUI
//! and web; shared branch-warning prose lives in [`crate::add_project_prose`].

use crate::git::RepoPathKind;
use crate::worker::BranchWarningKind;

/// Git observations collected during add-project preflight and passed to [`add_project_plan`].
#[derive(Clone, Debug)]
pub struct AddProjectInspection {
    /// How the path classifies (`repo_path_kind`).
    pub path_kind: RepoPathKind,
    /// The repo's current branch, or `None` on a detached HEAD.
    pub current_branch: Option<String>,
    /// The result of `branch_warning_kind` for the current branch, or `None`
    /// when the branch is the default (or the repo is detached / has no commits).
    pub branch_warning: Option<BranchWarningKind>,
    /// Whether the repo has at least one commit (a repo with an unborn HEAD
    /// cannot back a worktree until it gets an initial commit).
    pub has_commits: bool,
}

/// Typed preflight outcome for adding a project path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddProjectAction {
    /// The path is not a git repository: offer to initialize one.
    Init,
    /// The path is inside an existing work tree or git dir and cannot be added;
    /// `root` is `None` when inside a git dir.
    Blocked {
        /// The containing work tree's root, when known.
        root: Option<String>,
    },
    /// A repo with an unborn HEAD (no commits): offer to make an initial commit
    /// before adding.
    NeedsInitialCommit,
    /// The path is a bare or work-tree root ready to add (subject to the warning).
    Ready,
}

/// Branch warning emitted alongside a ready add-project plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddProjectWarning {
    /// No warning: the repo is on its default branch or not `Ready`.
    None,
    /// The repo is on a non-default branch and dux resolved the default for
    /// certain, so it may offer to check it out first.
    NotOnDefaultBranch {
        /// The repository's default branch.
        default_branch: String,
    },
    /// The repo is on a non-default branch but dux cannot identify the default,
    /// so it warns without offering a switch.
    NotOnDefaultBranchUnknown,
}

/// Preflight decision returned by [`add_project_plan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddProjectPlan {
    /// What adding the path will do, or why it cannot.
    pub action: AddProjectAction,
    /// What the add should warn about.
    pub warning: AddProjectWarning,
    /// Whether the surface may offer to check the default branch out first.
    pub can_checkout_default: bool,
}

/// Computes the add-project plan without I/O, in precedence order:
/// blocked > init > unborn commit > known default > heuristic warning > ready.
pub fn add_project_plan(inspection: &AddProjectInspection) -> AddProjectPlan {
    match &inspection.path_kind {
        RepoPathKind::InsideWorkTree { root } => {
            return AddProjectPlan {
                action: AddProjectAction::Blocked {
                    root: Some(root.to_string_lossy().to_string()),
                },
                warning: AddProjectWarning::None,
                can_checkout_default: false,
            };
        }
        RepoPathKind::InsideGitDir { .. } => {
            return AddProjectPlan {
                action: AddProjectAction::Blocked { root: None },
                warning: AddProjectWarning::None,
                can_checkout_default: false,
            };
        }
        RepoPathKind::NotARepo => {
            return AddProjectPlan {
                action: AddProjectAction::Init,
                warning: AddProjectWarning::None,
                can_checkout_default: false,
            };
        }
        // Indeterminate fails open so a transient git error does not offer `git init`.
        RepoPathKind::BareRoot | RepoPathKind::WorkTreeRoot | RepoPathKind::Indeterminate => {}
    }

    if !inspection.has_commits {
        return AddProjectPlan {
            action: AddProjectAction::NeedsInitialCommit,
            warning: AddProjectWarning::None,
            can_checkout_default: false,
        };
    }

    let (warning, can_checkout_default) =
        match (&inspection.current_branch, &inspection.branch_warning) {
            (Some(_), Some(BranchWarningKind::Known { default_branch })) => (
                AddProjectWarning::NotOnDefaultBranch {
                    default_branch: default_branch.clone(),
                },
                true,
            ),
            (Some(_), Some(BranchWarningKind::Heuristic)) => {
                (AddProjectWarning::NotOnDefaultBranchUnknown, false)
            }
            _ => (AddProjectWarning::None, false),
        };
    AddProjectPlan {
        action: AddProjectAction::Ready,
        warning,
        can_checkout_default,
    }
}

/// Base branch for a project's new worktrees; the variant tells surfaces
/// whether to render the base note neutrally or as a warning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectBase {
    /// The remote's default branch (`origin/HEAD`).
    RemoteDefault(String),
    /// Any other branch: the one the folder is on, or the `main` fallback when
    /// nothing better is known.
    Other(String),
}

impl ProjectBase {
    /// The branch's name.
    pub fn branch(&self) -> &str {
        match self {
            Self::RemoteDefault(branch) | Self::Other(branch) => branch,
        }
    }

    /// The branch's name, by value.
    pub fn into_branch(self) -> String {
        match self {
            Self::RemoteDefault(branch) | Self::Other(branch) => branch,
        }
    }

    /// Whether it is the remote's default branch.
    pub fn is_remote_default(&self) -> bool {
        match self {
            Self::RemoteDefault(_) => true,
            Self::Other(_) => false,
        }
    }
}

/// Whether a project add first checks the folder out at the remote's default
/// branch: the add dialog's "Check out the default branch before adding" box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultCheckout {
    /// The box is ticked: the folder moves to the default branch.
    CheckOutDefault,
    /// The box is unticked: the folder stays on the branch it is on.
    StayOnCurrent,
}

/// Selects a project's base branch at add time without I/O, falling back
/// to `remote_default` or `"main"` on a detached HEAD.
pub fn project_base_at_add(
    current_branch: Option<&str>,
    remote_default: Option<&str>,
    check_out_default: DefaultCheckout,
) -> ProjectBase {
    match (current_branch, remote_default) {
        (_, Some(default)) if check_out_default == DefaultCheckout::CheckOutDefault => {
            ProjectBase::RemoteDefault(default.to_string())
        }
        (Some(current), Some(default)) if current == default => {
            ProjectBase::RemoteDefault(default.to_string())
        }
        (Some(current), _) => ProjectBase::Other(current.to_string()),
        (None, Some(default)) => ProjectBase::RemoteDefault(default.to_string()),
        (None, None) => ProjectBase::Other("main".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Vector {
        name: &'static str,
        inspection: AddProjectInspection,
        expect: AddProjectPlan,
    }

    fn vectors() -> Vec<Vector> {
        let mut all = vectors_that_stop_short();
        all.extend(vectors_that_are_ready());
        all
    }

    fn vectors_that_stop_short() -> Vec<Vector> {
        vec![
            Vector {
                name: "inside a work tree is blocked (root named)",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::InsideWorkTree {
                        root: PathBuf::from("/repo"),
                    },
                    current_branch: None,
                    branch_warning: None,
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Blocked {
                        root: Some("/repo".to_string()),
                    },
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
            Vector {
                name: "inside a git dir is blocked (no root)",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::InsideGitDir {
                        git_dir: PathBuf::from("/repo/.git"),
                    },
                    current_branch: None,
                    branch_warning: None,
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Blocked { root: None },
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
            Vector {
                name: "a plain folder offers init",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::NotARepo,
                    current_branch: None,
                    branch_warning: None,
                    has_commits: false,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Init,
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
            Vector {
                name: "an unborn repo needs an initial commit (branch warning moot)",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::WorkTreeRoot,
                    current_branch: Some("feature".to_string()),
                    branch_warning: Some(BranchWarningKind::Heuristic),
                    has_commits: false,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::NeedsInitialCommit,
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
        ]
    }

    fn vectors_that_are_ready() -> Vec<Vector> {
        vec![
            Vector {
                name: "on a non-default branch with a known default: checkout offered",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::WorkTreeRoot,
                    current_branch: Some("feature".to_string()),
                    branch_warning: Some(BranchWarningKind::Known {
                        default_branch: "main".to_string(),
                    }),
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Ready,
                    warning: AddProjectWarning::NotOnDefaultBranch {
                        default_branch: "main".to_string(),
                    },
                    can_checkout_default: true,
                },
            },
            Vector {
                name: "on a non-default branch, default unknown: heuristic warn, no checkout",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::WorkTreeRoot,
                    current_branch: Some("wip".to_string()),
                    branch_warning: Some(BranchWarningKind::Heuristic),
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Ready,
                    warning: AddProjectWarning::NotOnDefaultBranchUnknown,
                    can_checkout_default: false,
                },
            },
            Vector {
                name: "on the default branch: ready, no warning",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::WorkTreeRoot,
                    current_branch: Some("main".to_string()),
                    branch_warning: None,
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Ready,
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
            Vector {
                name: "detached HEAD on a committed repo: ready, no warning",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::WorkTreeRoot,
                    current_branch: None,
                    branch_warning: None,
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Ready,
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
            Vector {
                name: "a bare root on default is ready",
                inspection: AddProjectInspection {
                    path_kind: RepoPathKind::BareRoot,
                    current_branch: Some("main".to_string()),
                    branch_warning: None,
                    has_commits: true,
                },
                expect: AddProjectPlan {
                    action: AddProjectAction::Ready,
                    warning: AddProjectWarning::None,
                    can_checkout_default: false,
                },
            },
        ]
    }

    #[test]
    fn add_project_plan_matches_the_shared_decision_matrix() {
        for v in vectors() {
            assert_eq!(add_project_plan(&v.inspection), v.expect, "{}", v.name);
        }
    }

    struct BaseVector {
        name: &'static str,
        current_branch: Option<&'static str>,
        remote_default: Option<&'static str>,
        check_out_default: DefaultCheckout,
        expect: ProjectBase,
    }

    fn base_vectors() -> Vec<BaseVector> {
        vec![
            BaseVector {
                name: "known default, box ticked: the default branch",
                current_branch: Some("feature"),
                remote_default: Some("main"),
                check_out_default: DefaultCheckout::CheckOutDefault,
                expect: ProjectBase::RemoteDefault("main".to_string()),
            },
            BaseVector {
                name: "known default, box unticked: the branch the folder is on",
                current_branch: Some("feature"),
                remote_default: Some("main"),
                check_out_default: DefaultCheckout::StayOnCurrent,
                expect: ProjectBase::Other("feature".to_string()),
            },
            BaseVector {
                name: "no known default (heuristic): the current branch",
                current_branch: Some("wip"),
                remote_default: None,
                check_out_default: DefaultCheckout::StayOnCurrent,
                expect: ProjectBase::Other("wip".to_string()),
            },
            BaseVector {
                name: "already on the known default: the default branch",
                current_branch: Some("main"),
                remote_default: Some("main"),
                check_out_default: DefaultCheckout::StayOnCurrent,
                expect: ProjectBase::RemoteDefault("main".to_string()),
            },
            BaseVector {
                name: "detached HEAD with a known default: the default branch",
                current_branch: None,
                remote_default: Some("trunk"),
                check_out_default: DefaultCheckout::StayOnCurrent,
                expect: ProjectBase::RemoteDefault("trunk".to_string()),
            },
            BaseVector {
                name: "detached HEAD checked out to the known default: the default branch",
                current_branch: None,
                remote_default: Some("trunk"),
                check_out_default: DefaultCheckout::CheckOutDefault,
                expect: ProjectBase::RemoteDefault("trunk".to_string()),
            },
            BaseVector {
                name: "detached HEAD, nothing known: the main fallback",
                current_branch: None,
                remote_default: None,
                check_out_default: DefaultCheckout::StayOnCurrent,
                expect: ProjectBase::Other("main".to_string()),
            },
            BaseVector {
                name: "a checkout asked for with no known default cannot happen: current wins",
                current_branch: Some("wip"),
                remote_default: None,
                check_out_default: DefaultCheckout::CheckOutDefault,
                expect: ProjectBase::Other("wip".to_string()),
            },
        ]
    }

    #[test]
    fn project_base_at_add_matches_the_base_branch_matrix() {
        for v in base_vectors() {
            assert_eq!(
                project_base_at_add(v.current_branch, v.remote_default, v.check_out_default),
                v.expect,
                "{}",
                v.name
            );
        }
    }

    #[test]
    fn a_project_base_names_its_branch_whichever_kind_it_is() {
        assert_eq!(ProjectBase::RemoteDefault("main".into()).branch(), "main");
        assert_eq!(ProjectBase::Other("wip".into()).into_branch(), "wip");
        assert!(ProjectBase::RemoteDefault("main".into()).is_remote_default());
        assert!(!ProjectBase::Other("wip".into()).is_remote_default());
    }
}
