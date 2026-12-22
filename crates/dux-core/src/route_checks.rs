//! The checks the web routes make for a command before handing it to the
//! engine, so the git and filesystem reads run on the blocking pool.

use std::path::{Path, PathBuf};

use crate::git;
use crate::model::{AgentSession, Project};

/// What adding a repository as a project read about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddProjectChecked {
    /// The repository root, canonicalized.
    pub validated: PathBuf,
    /// The checked-out branch, `None` on a detached HEAD.
    pub branch: Option<String>,
    /// The base new worktrees branch from, the folder staying where it is.
    pub base: String,
}

/// What checking out the default branch before an add read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutDefaultChecked {
    /// The repository root, canonicalized.
    pub validated: PathBuf,
    /// The checked-out branch, `None` on a detached HEAD.
    pub branch: Option<String>,
    /// The default branch the add switches to.
    pub default_branch: String,
}

/// What creating an initial commit before an add read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitialCommitChecked {
    /// A commit has landed since the client looked: the add is a plain one.
    Born(AddProjectChecked),
    /// Still no commits: the bootstrap runs.
    Unborn {
        /// The repository root, canonicalized.
        validated: PathBuf,
        /// The branch the commit lands on, empty when git names none.
        branch: String,
        /// The project's base once added.
        leading_branch: String,
    },
}

impl InitialCommitChecked {
    /// The repository root the check validated.
    pub fn validated(&self) -> &Path {
        match self {
            InitialCommitChecked::Born(checked) => &checked.validated,
            InitialCommitChecked::Unborn { validated, .. } => validated,
        }
    }
}

/// The worktree an agent is started in, as the listing found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptChecked {
    /// The worktree's path as the listing names it.
    pub path: PathBuf,
    /// Its branch's name.
    pub branch_name: String,
    /// Who made it: dux's own is adopted, the person's is run in place.
    pub made_by: crate::worker::WorktreeMaker,
}

/// The repository at `path`, validated against `registered` (the project
/// paths as stored), for a plain add.
///
/// # Errors
///
/// The add's refusal: not an addable repository root, already a project, or
/// no commits yet; [`crate::answer::Failed`] when git could not look at the
/// folder or read its commit state or branch.
pub fn check_add_project(path: &str, registered: &[String]) -> anyhow::Result<AddProjectChecked> {
    let validated = validated_for_add(path, registered)?;
    if commit_state_for_add(&validated)? == git::CommitState::Unborn {
        return Err(crate::answer::Refused::status(
            crate::add_project_prose::no_commits_prose(&validated).into(),
        )
        .into());
    }
    plain_add_checked(validated)
}

fn plain_add_checked(validated: PathBuf) -> anyhow::Result<AddProjectChecked> {
    let branch = current_branch_for_add(&validated)?;
    // The add dialog's unticked box: the folder stays where it is.
    let base = crate::project_browser::project_base_for_add(
        &validated,
        branch.as_deref(),
        crate::add_project_plan::DefaultCheckout::StayOnCurrent,
    )
    .into_branch();
    Ok(AddProjectChecked {
        validated,
        branch,
        base,
    })
}

/// The repository at `path` for a check-out-the-default-then-add.
///
/// # Errors
///
/// The add's refusal: not an addable repository root, already a project, no
/// commits yet, or no default branch dux can name for certain;
/// [`crate::answer::Failed`] when git could not look at the folder or read
/// its commit state, branch or default branch.
pub fn check_add_project_checkout_default(
    path: &str,
    registered: &[String],
) -> anyhow::Result<CheckoutDefaultChecked> {
    let validated = validated_for_add(path, registered)?;
    if commit_state_for_add(&validated)? == git::CommitState::Unborn {
        return Err(crate::answer::Refused::status(
            crate::add_project_prose::no_commits_for_default_branch_prose(&validated).into(),
        )
        .into());
    }
    let branch = current_branch_for_add(&validated)?;
    let remote_default = git::remote_default_branch_checked(&validated).map_err(|error| {
        check_failed(
            "dux could not read the repository's default branch, so it did not add it",
            &error,
        )
    })?;
    let default_branch =
        crate::wire::checkout_default_target(&validated, branch.as_deref(), remote_default)?;
    Ok(CheckoutDefaultChecked {
        validated,
        branch,
        default_branch,
    })
}

/// The repository at `path` for an initial-commit-then-add.
///
/// # Errors
///
/// The add's refusal: not an addable repository root, or already a project;
/// [`crate::answer::Failed`] when git could not look at the folder, settle
/// the commit state or read the branch.
pub fn check_add_project_create_initial_commit(
    path: &str,
    registered: &[String],
) -> anyhow::Result<InitialCommitChecked> {
    let validated = validated_for_add(path, registered)?;
    // A commit may have landed since the client looked; only a still-Unborn repo
    // bootstraps.
    match git::repo_commit_state(&validated) {
        git::CommitState::Unborn => {}
        git::CommitState::Born => {
            return plain_add_checked(validated).map(InitialCommitChecked::Born);
        }
        git::CommitState::Indeterminate => {
            return Err(failed(crate::status_text![
                "Couldn't determine the commit state of ",
                q(validated.to_string_lossy()),
                "; not creating an initial commit. Check the repository and retry."
            ]));
        }
    }
    let branch = current_branch_for_add(&validated)?.unwrap_or_default();
    let leading_branch = crate::project_browser::leading_branch_for_project(
        &validated,
        (!branch.is_empty()).then_some(branch.as_str()),
    );
    Ok(InitialCommitChecked::Unborn {
        validated,
        branch,
        leading_branch,
    })
}

/// The folder at `path` for an init-then-add, resolved.
///
/// # Errors
///
/// The add's refusal: not an existing folder, already a repository or inside
/// one, one git cannot classify, or already a project.
pub fn check_add_project_init_repo(path: &str, registered: &[String]) -> anyhow::Result<PathBuf> {
    crate::project_browser::validate_init_path(path, registered)
        .map_err(|status| crate::answer::Refused::status(status).into())
}

/// The worktree at `worktree_path` that an agent of `project` may be started
/// in: one of the project's worktrees, dux's or the person's own, that no
/// agent works in and that [`crate::worker::WorktreeUnavailable`] does not rule
/// out. `projects` are every dux project.
///
/// # Errors
///
/// [`crate::answer::Failed`] when git cannot list the project's worktrees;
/// the refusal, saying why, when no agent may be started in it.
pub fn check_adopt_worktree(
    project: &Project,
    paths: &crate::config::DuxPaths,
    sessions: &[AgentSession],
    projects: &[Project],
    worktree_path: &str,
) -> anyhow::Result<AdoptChecked> {
    let requested = crate::project_browser::canonical_or_original(Path::new(worktree_path));
    let worktrees = git::list_worktrees(Path::new(&project.path)).map_err(|error| {
        check_failed(
            "dux could not list this project's worktrees, so it did not adopt the worktree",
            &error,
        )
    })?;
    let entry = crate::project_browser::classify_project_worktrees(
        project, paths, sessions, projects, worktrees,
    )
    .into_iter()
    .find(|entry| entry.path == requested)
    .ok_or_else(|| not_adoptable(worktree_path, &project.name))?;
    if let Some(reason) = entry.unavailable() {
        return Err(crate::answer::Refused::prose(
            crate::project_browser::worktree_unavailable_prose(
                &reason,
                Path::new(worktree_path),
                &project.name,
            ),
        )
        .into());
    }
    // `branch_name` is the row label, `detached <sha>` for a detached HEAD;
    // the agent's branch is the real branch, which an available worktree has.
    let Some(branch_name) = entry.branch else {
        return Err(no_branch_checked_out(worktree_path));
    };
    Ok(AdoptChecked {
        path: entry.path,
        branch_name,
        made_by: entry.made_by,
    })
}

/// The repository root at `path`, validated against `registered` for an add.
///
/// # Errors
///
/// [`crate::answer::Failed`] when dux or git could not look at the folder;
/// the add's refusal when the path is missing or a file, or git looked and
/// found no addable repository.
fn validated_for_add(path: &str, registered: &[String]) -> anyhow::Result<PathBuf> {
    let folder = crate::project_browser::canonical_or_original(Path::new(path.trim()));
    let could_not_look = |error: &anyhow::Error| {
        check_failed(
            crate::status_text![
                "dux could not look at the folder ",
                q(folder.display()),
                ", so it did not add it"
            ],
            error,
        )
    };
    match std::fs::metadata(&folder) {
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(crate::answer::Refused::status(
                crate::add_project_prose::folder_gone_prose(&folder).into(),
            )
            .into());
        }
        Err(error) => return Err(could_not_look(&error.into())),
        Ok(meta) if !meta.is_dir() => {
            return Err(crate::answer::Refused::status(
                crate::add_project_prose::not_a_folder_prose(&folder).into(),
            )
            .into());
        }
        Ok(_) => {}
    }
    // The probe's answer decides, so git is asked whether the folder is a
    // repository once.
    if !git::probe_git_repo(&folder).map_err(|error| could_not_look(&error))? {
        return Err(crate::answer::Refused::status(
            crate::add_project_prose::not_a_git_repository_prose(&folder).into(),
        )
        .into());
    }
    crate::project_browser::validate_add_path_known(
        path,
        registered,
        crate::project_browser::RepositoryAnswer::Yes,
    )
    .map_err(|status| anyhow::Error::new(crate::answer::Refused::status(status)))
}

/// Whether the repository at `validated` has commits yet.
///
/// # Errors
///
/// [`crate::answer::Failed`] when git cannot tell.
fn commit_state_for_add(validated: &Path) -> anyhow::Result<git::CommitState> {
    git::repo_commit_state_checked(validated).map_err(|error| {
        check_failed(
            "dux could not read whether the repository has commits, so it did not add it",
            &error,
        )
    })
}

/// The branch the repository at `validated` is on, `None` on a detached HEAD.
///
/// # Errors
///
/// [`crate::answer::Failed`] when git cannot read it.
fn current_branch_for_add(validated: &Path) -> anyhow::Result<Option<String>> {
    git::current_branch_opt(validated).map_err(|error| {
        check_failed(
            "dux could not read which branch the repository is on, so it did not add it",
            &error,
        )
    })
}

/// A check that could not be carried out, as dux's failure rather than a
/// refusal: `what` happened, then git's own words and what to do next.
fn check_failed(
    what: impl Into<crate::status_text::StatusText>,
    error: &anyhow::Error,
) -> anyhow::Error {
    let why = format!("{error:#}");
    let why = why.trim_end().trim_end_matches('.');
    failed(crate::status_text![
        what.into(),
        format!(": {why}. Check that the folder is there and git can read it, then try again.")
    ])
}

/// `sentence` as dux's own failure, its names kept as chips.
fn failed(sentence: crate::status_text::StatusText) -> anyhow::Error {
    crate::answer::Refused {
        reason: crate::answer::Reason::Failed,
        ..crate::answer::Refused::status(sentence)
    }
    .into()
}

/// The refusal for a path that is no worktree of the project's repository.
pub(crate) fn not_adoptable(worktree_path: &str, project_name: &str) -> anyhow::Error {
    crate::answer::Refused::status(crate::status_text![
        "Folder ",
        q(worktree_path),
        " is not a worktree of the repository of project ",
        q(project_name),
        ", so dux did not start an agent in it. Pick one of the project's worktrees."
    ])
    .into()
}

/// The refusal for a worktree whose HEAD is detached, so it has no branch to
/// name the agent after.
fn no_branch_checked_out(worktree_path: &str) -> anyhow::Error {
    crate::answer::Refused::prose(no_branch_checked_out_prose(worktree_path)).into()
}

/// The sentence [`no_branch_checked_out`] builds, for a create that meets the
/// same detached worktree in its own step.
pub fn no_branch_checked_out_prose(worktree_path: &str) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("Worktree ")
        .name(worktree_path)
        .text(
            " has no branch checked out, so dux did not start an agent in it. Check out a \
             branch in it, then try again.",
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{git, repo};
    use crate::test_scratch::ScratchDir;

    /// What the refusals of the add and adopt checks carry as names, and the
    /// reason they are answered by.
    fn chips_and_reason(error: &anyhow::Error) -> (Vec<String>, crate::answer::Reason) {
        let reasoned = crate::answer::reason_of(error);
        let names = reasoned
            .segments
            .unwrap_or_default()
            .into_iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        (names, reasoned.reason)
    }

    #[test]
    fn the_refusals_of_the_adopt_and_add_checks_name_the_folder_and_project_as_chips() {
        let error = not_adoptable("/wt/gone", "web");
        assert_eq!(
            chips_and_reason(&error),
            (
                vec!["/wt/gone".to_string(), "web".to_string()],
                crate::answer::Reason::Refused
            )
        );
        assert!(
            error
                .to_string()
                .starts_with("Folder \"/wt/gone\" is not a worktree of the repository")
        );

        let cause = anyhow::anyhow!("git could not run");
        let error = check_failed(
            crate::status_text![
                "dux could not look at the folder ",
                q("/work/api"),
                ", so it did not add it"
            ],
            &cause,
        );
        assert_eq!(
            chips_and_reason(&error),
            (vec!["/work/api".to_string()], crate::answer::Reason::Failed)
        );
        assert!(
            error.to_string().starts_with(
                "dux could not look at the folder \"/work/api\", so it did not add it: git could not run."
            ),
            "{error}"
        );
    }

    /// A project `p1` over a real repository in `root`, and the paths of a dux
    /// whose managed worktrees live under `root`.
    fn a_project_with_managed_worktree(
        scratch: &ScratchDir,
    ) -> (Project, crate::config::DuxPaths, PathBuf) {
        let root = scratch.path();
        let repository = repo(root);
        let project = crate::engine::test_support::sample_project(
            "p1",
            repository.to_str().expect("a utf-8 path"),
        );
        let worktree = root.join("worktrees").join(&project.name).join("agent-one");
        std::fs::create_dir_all(worktree.parent().expect("a parent")).expect("worktrees folder");
        git(
            &repository,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "agent-one",
                worktree.to_str().expect("a utf-8 path"),
            ],
        );
        let paths = crate::config::DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        (project, paths, worktree)
    }

    /// A managed worktree on a branch is adopted under that branch's name.
    #[test]
    fn a_worktree_on_a_branch_is_adopted_under_its_branch() {
        let scratch = ScratchDir::new();
        let (project, paths, worktree) = a_project_with_managed_worktree(&scratch);
        let checked = check_adopt_worktree(
            &project,
            &paths,
            &[],
            &[],
            worktree.to_str().expect("a utf-8 path"),
        )
        .expect("a worktree on a branch is adoptable");
        assert_eq!(checked.branch_name, "agent-one");
    }

    /// A worktree the person made outside dux's folder is one an agent may be
    /// started in, as the person's own.
    #[test]
    fn a_worktree_the_person_made_is_offered_as_their_own() {
        let scratch = ScratchDir::new();
        let (project, paths, _managed) = a_project_with_managed_worktree(&scratch);
        let mine = scratch.path().join("mine");
        git(
            Path::new(&project.path),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "mine",
                mine.to_str().unwrap(),
            ],
        );
        let checked = check_adopt_worktree(&project, &paths, &[], &[], mine.to_str().unwrap())
            .expect("the person's worktree is offered");
        assert_eq!(checked.branch_name, "mine");
        assert_eq!(checked.made_by, crate::worker::WorktreeMaker::Person);
        assert_eq!(checked.path, mine.canonicalize().unwrap());
    }

    /// A worktree in dux's own folder that dux has no record of making, outside
    /// the project's folder or inside another worktree there under a name an
    /// older dux could have given, is refused: dux cannot tell whose it is.
    #[test]
    fn a_worktree_in_duxs_folder_of_unknown_maker_is_refused() {
        let scratch = ScratchDir::new();
        let (project, paths, managed) = a_project_with_managed_worktree(&scratch);
        let add = |branch: &str, path: &Path| {
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("a parent folder");
            git(
                Path::new(&project.path),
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
        let stray = paths.worktrees_root.join("old-name").join("stray");
        add("stray", &stray);
        let nested = managed.join("login");
        add("agent-one-login", &nested);

        for path in [&stray, &nested] {
            let spelled = path.to_str().unwrap();
            let refusal = check_adopt_worktree(&project, &paths, &[], &[], spelled)
                .expect_err("dux cannot tell who made it");
            let message = refusal.to_string();
            assert!(
                message.contains("dux cannot tell whether it made it"),
                "{message}"
            );
            assert!(!message.contains("did not make"), "{message}");
        }
    }

    /// A path given with a trailing slash, with `..` or through a link is
    /// judged as the worktree it really is.
    #[test]
    fn a_requested_path_is_judged_where_it_really_is() {
        use crate::worker::WorktreeMaker;
        let scratch = ScratchDir::new();
        let (project, paths, managed) = a_project_with_managed_worktree(&scratch);
        let mine = scratch.path().join("mine");
        git(
            Path::new(&project.path),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "mine",
                mine.to_str().unwrap(),
            ],
        );
        let link_to_mine = scratch.path().join("link-to-mine");
        std::os::unix::fs::symlink(&mine, &link_to_mine).unwrap();
        let link_to_managed = scratch.path().join("link-to-managed");
        std::os::unix::fs::symlink(&managed, &link_to_managed).unwrap();
        let mine_real = mine.canonicalize().unwrap();
        let managed_real = managed.canonicalize().unwrap();

        let spellings = [
            (
                format!("{}/", mine.display()),
                &mine_real,
                WorktreeMaker::Person,
            ),
            (
                format!("{}/../mine", paths.worktrees_root.display()),
                &mine_real,
                WorktreeMaker::Person,
            ),
            (
                link_to_mine.display().to_string(),
                &mine_real,
                WorktreeMaker::Person,
            ),
            (
                format!("{}/", link_to_managed.display()),
                &managed_real,
                WorktreeMaker::Dux,
            ),
        ];
        for (spelled, real, maker) in spellings {
            let checked = check_adopt_worktree(&project, &paths, &[], &[], &spelled);
            let Ok(checked) = checked else {
                panic!("{spelled} is offered: {checked:?}");
            };
            assert_eq!((&checked.path, checked.made_by), (real, maker), "{spelled}");
        }
    }

    /// A worktree whose HEAD is detached has no branch to adopt: the listing's
    /// `detached <sha>` row label is not a branch, so the check refuses it and
    /// says to check a branch out in it.
    #[test]
    fn a_detached_worktree_is_refused_rather_than_given_its_row_label_as_a_branch() {
        let scratch = ScratchDir::new();
        let (project, paths, worktree) = a_project_with_managed_worktree(&scratch);
        let spelled = worktree.to_str().expect("a utf-8 path");
        git(&worktree, &["checkout", "-q", "--detach"]);

        let refusal = check_adopt_worktree(&project, &paths, &[], &[], spelled)
            .expect_err("a detached worktree has no branch to adopt");
        let message = refusal.to_string();
        assert!(message.contains(spelled), "{message}");
        assert!(message.contains("no branch checked out"), "{message}");
        assert!(
            message.contains("Check out a branch in it, then try again"),
            "{message}"
        );
        assert!(
            !message.contains("detached "),
            "the row label is not a branch: {message}"
        );
    }

    /// A folder git says is not a repository is refused from the probe's own
    /// answer: the add does not look again through the path gate, which would
    /// ask the same question a second time.
    #[test]
    fn a_folder_outside_a_repository_is_refused_from_the_probes_answer() {
        let scratch = ScratchDir::new();
        let folder = scratch.path().join("plain");
        std::fs::create_dir_all(&folder).expect("a plain folder");
        let spelled = folder.to_str().expect("a utf-8 path");

        let (refusal, logged) = crate::logger::capture_for_test(|| check_add_project(spelled, &[]));

        let err = refusal.expect_err("a plain folder is not a project");
        assert!(err.to_string().contains("is not a git repository"), "{err}");
        assert!(
            !logged
                .iter()
                .any(|line| line.contains("add project rejected")),
            "the folder was looked at again after the probe said it is no repository: {logged:?}"
        );
    }

    /// The add gate takes the probe's answer: a real repository is refused when
    /// the answer says it is none, so the gate never asks git a second time.
    #[test]
    fn an_accepted_folder_does_not_ask_git_again() {
        let scratch = ScratchDir::new();
        let repository = repo(scratch.path());
        let spelled = repository.to_str().expect("a utf-8 path");

        let refusal = crate::project_browser::validate_add_path_known(
            spelled,
            &[],
            crate::project_browser::RepositoryAnswer::No,
        )
        .expect_err("the probe's answer is what decides");
        assert!(refusal.contains("is not a git repository"), "{refusal}");
        crate::project_browser::validate_add_path_known(
            spelled,
            &[],
            crate::project_browser::RepositoryAnswer::Yes,
        )
        .expect("a repository root is addable");
    }
}
