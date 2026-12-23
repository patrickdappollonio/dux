//! Project-browser and project-worktree intelligence helpers. Pure free
//! functions used by the project-browser worker (`spawn_browser_entries`),
//! the worktree picker (`spawn_project_worktrees_worker`), and the project
//! branch-status worker (`spawn_project_branch_status_checks`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::config::{Config, DuxPaths, ProjectConfig, expand_path};
use crate::folder_wait::{FolderLead, Late, Look};
use crate::git::{self, GitWorktree};
use crate::model::{AgentSession, Project, ProjectBranchStatus, ProviderKind};
use crate::worker::{
    BranchWarningKind, BrowserEntry, NonDefaultBranchAction, ProjectWorktreeEntry, WorkerEvent,
};

/// The add-project browser's rows for `dir`: its visible subdirectories, repositories first then by
/// name, under a `../` row for its parent.
pub fn browser_entries(dir: &Path) -> Vec<BrowserEntry> {
    let mut entries = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flat_map(|entries| entries.filter_map(Result::ok))
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                return None;
            }
            let is_git_repo = path.join(".git").exists();
            let label = if is_git_repo {
                name
            } else {
                format!("{name}/")
            };
            Some(BrowserEntry {
                is_git_repo,
                path,
                label,
                is_parent: false,
            })
        })
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| {
        b.is_git_repo
            .cmp(&a.is_git_repo)
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    if let Some(parent) = dir.parent() {
        entries.insert(
            0,
            BrowserEntry {
                path: parent.to_path_buf(),
                label: "../".to_string(),
                is_git_repo: false,
                is_parent: true,
            },
        );
    }
    entries
}

/// Resolve the directory the add-project browser should open at, from config:
/// `[defaults] start_directory` when set and a usable directory that answers
/// at once (with a leading `~` read as the home directory), then `$HOME`, then
/// the process's working directory, then `.`.
pub fn resolve_start_dir(config: &Config) -> PathBuf {
    config
        .defaults
        .start_directory
        .as_deref()
        .map(expand_home_prefix)
        .filter(|p| crate::home_path::dir_is_usable(p))
        .unwrap_or_else(|| {
            std::env::var("HOME").map_or_else(
                |_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                PathBuf::from,
            )
        })
}

/// `raw` with a leading `~` read as the home directory, or `raw` itself when it
/// starts with anything else.
fn expand_home_prefix(raw: &str) -> PathBuf {
    let home = || home::home_dir().filter(|home| home.is_absolute());
    match raw.strip_prefix("~/") {
        Some(rest) => home().map_or_else(|| PathBuf::from(raw), |home| home.join(rest)),
        None if raw == "~" => home().unwrap_or_else(|| PathBuf::from(raw)),
        None => PathBuf::from(raw),
    }
}

/// The folders whose path starts with `input`, as a person types a path: those in
/// `input` itself when it ends in `/`, else those in its parent whose name starts
/// with its last part, each ending in `/`, sorted. Reads the disk: call it on a worker.
pub fn folder_completions(input: &str) -> Vec<String> {
    let input_path = PathBuf::from(input);
    let (search_dir, prefix) = if input_path.is_dir() && input.ends_with('/') {
        (input_path, String::new())
    } else {
        let parent = input_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("/"));
        let file_name = input_path
            .file_name()
            .map_or_default(|f| f.to_string_lossy().to_string());
        (parent.to_path_buf(), file_name)
    };

    let Ok(read) = std::fs::read_dir(search_dir.clone()) else {
        return Vec::new();
    };
    let prefix_lower = prefix.to_lowercase();
    let mut candidates: Vec<String> = read
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            !name.starts_with('.') && name.starts_with(&prefix_lower)
        })
        .map(|entry| {
            let mut full = search_dir
                .join(entry.file_name())
                .to_string_lossy()
                .to_string();
            full.push('/');
            full
        })
        .collect();
    candidates.sort();
    candidates
}

/// `path` canonicalized, or `path` itself when it cannot be. Reads the disk:
/// never call it on the engine's or the interface's thread.
pub fn canonical_or_original(path: &Path) -> PathBuf {
    crate::folder_wait::reach_disk(path);
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Whether two stored paths name the same directory on disk, compared with their
/// links followed, as [`crate::folder_wait::lexical_and_real`] answers them.
pub fn same_directory(a: &str, b: &str) -> bool {
    crate::worktree_ops::path_key(Path::new(a)) == crate::worktree_ops::path_key(Path::new(b))
}

/// Resolve the leading branch for a project: the remote's default when available,
/// else `current_branch`, else `main`.
pub fn leading_branch_for_project(path: &Path, current_branch: Option<&str>) -> String {
    match git::remote_default_branch(path) {
        Some(default) => default,
        None => current_branch.map_or_else(|| "main".to_string(), std::string::ToString::to_string),
    }
}

/// The base a repository gets when it is added as a project, from
/// [`crate::add_project_plan::project_base_at_add`] and the remote's default.
pub fn project_base_for_add(
    path: &Path,
    current_branch: Option<&str>,
    check_out_default: crate::add_project_plan::DefaultCheckout,
) -> crate::add_project_plan::ProjectBase {
    crate::add_project_plan::project_base_at_add(
        current_branch,
        git::remote_default_branch(path).as_deref(),
        check_out_default,
    )
}

/// Where `stored` (a directory as stored) really is, looked up now and
/// remembered. Blocking: call it off the engine thread.
pub fn resolve_path_key(stored: &str) -> PathBuf {
    crate::worktree_ops::path_key(Path::new(stored))
}

/// Where `stored` really is, as dux last learned it; safe on the engine thread.
pub(crate) fn known_path_key(stored: &str) -> PathBuf {
    crate::folder_wait::known_real(Path::new(stored))
}

/// What a git probe answered about whether the folder an add names is a
/// repository: the gate takes that answer rather than asking git a second time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RepositoryAnswer {
    /// Git found a repository at or above the folder.
    Yes,
    /// Git found no repository at or above the folder.
    No,
}

/// The check [`crate::engine::Engine::validate_project_add_path`] makes, against
/// `registered`, the project paths as stored. Blocking: it asks git.
///
/// # Errors
///
/// Returns the sentence when the path is not a git repository,
/// sits inside one or its git directory, or is already a project.
pub fn validate_add_path(
    raw_path: &str,
    registered: &[String],
) -> Result<PathBuf, crate::status_text::StatusText> {
    let repository = if git::is_git_repo(Path::new(raw_path.trim())) {
        RepositoryAnswer::Yes
    } else {
        RepositoryAnswer::No
    };
    validate_add_path_known(raw_path, registered, repository)
}

/// [`validate_add_path`] for a caller whose git probe already answered whether
/// the folder is a repository, so the gate does not ask the same question again.
///
/// # Errors
///
/// As [`validate_add_path`].
pub(crate) fn validate_add_path_known(
    raw_path: &str,
    registered: &[String],
    repository: RepositoryAnswer,
) -> Result<PathBuf, crate::status_text::StatusText> {
    let trimmed = raw_path.trim();
    let path = PathBuf::from(trimmed)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(trimmed));
    if !path.exists() || repository == RepositoryAnswer::No {
        crate::logger::error(&format!("add project rejected for {}", path.display()));
        return Err(crate::add_project_prose::not_a_git_repository_prose(&path).into());
    }
    // Fail open on Indeterminate, and let WorkTreeRoot and BareRoot pass (bare
    // adds are shipped); NotARepo cannot happen after the check above.
    match git::repo_path_kind(&path) {
        git::RepoPathKind::InsideWorkTree { root } => {
            return Err(crate::add_project_prose::inside_git_repository_prose(&path, &root).into());
        }
        git::RepoPathKind::InsideGitDir { .. } => {
            return Err(crate::add_project_prose::inside_git_directory_prose(&path).into());
        }
        _ => {}
    }
    // At once, so projects on a silent drive are waited for together.
    let _ = crate::folder_wait::unanswered_among(registered.iter().map(Path::new));
    if registered
        .iter()
        .any(|registered| resolve_path_key(registered) == path)
    {
        return Err(crate::add_project_prose::already_registered_prose(&path).into());
    }
    Ok(path)
}

/// The check [`crate::engine::Engine::validate_project_init_path`] makes, against
/// `registered`, the project paths as stored. Blocking, like [`validate_add_path`].
///
/// # Errors
///
/// Returns the sentence when the path is not an existing folder, is or sits
/// inside a git repository, cannot be classified, or is already a project.
pub fn validate_init_path(
    raw_path: &str,
    registered: &[String],
) -> Result<PathBuf, crate::status_text::StatusText> {
    let trimmed = raw_path.trim();
    let path = match PathBuf::from(trimmed).canonicalize() {
        Ok(path) if path.is_dir() => path,
        _ => {
            return Err(crate::add_project_prose::not_an_existing_folder_prose(trimmed).into());
        }
    };
    match git::repo_path_kind(&path) {
        git::RepoPathKind::NotARepo => {}
        git::RepoPathKind::WorkTreeRoot | git::RepoPathKind::BareRoot => {
            return Err(crate::add_project_prose::already_a_git_repository_prose(&path).into());
        }
        git::RepoPathKind::InsideWorkTree { root } => {
            return Err(crate::add_project_prose::inside_git_repository_prose(&path, &root).into());
        }
        git::RepoPathKind::InsideGitDir { .. } => {
            return Err(crate::add_project_prose::inside_git_directory_prose(&path).into());
        }
        git::RepoPathKind::Indeterminate => {
            return Err(crate::add_project_prose::undetermined_repository_prose(&path).into());
        }
    }
    // At once, so projects on a silent drive are waited for together.
    let _ = crate::folder_wait::unanswered_among(registered.iter().map(Path::new));
    if registered
        .iter()
        .any(|registered| resolve_path_key(registered) == path)
    {
        return Err(crate::add_project_prose::already_registered_prose(&path).into());
    }
    Ok(path)
}

/// What the add-project flows learn about a folder before deciding what to
/// do with it, read in one blocking call so a worker can make it.
#[derive(Clone, Debug)]
pub enum AddPathProbe {
    /// A repository root that may be added, with what git says about it.
    Repository(RepositoryProbe),
    /// Not addable as it is, but a plain folder `git init` could adopt.
    Initable {
        /// The folder, canonicalized.
        path: PathBuf,
        /// The starter-ignore folders found in it.
        gitignore_candidates: Vec<String>,
        /// Why it cannot be added as it is.
        add_refusal: crate::status_text::StatusText,
    },
    /// Not addable, with the sentence that says why.
    Refused(crate::status_text::StatusText),
}

/// A repository root [`probe_add_path`] found addable.
#[derive(Clone, Debug)]
pub struct RepositoryProbe {
    /// The repository root, canonicalized.
    pub path: PathBuf,
    /// The checked-out branch, empty on a detached HEAD.
    pub branch: String,
    /// The observations [`crate::add_project_plan::add_project_plan`] decides
    /// from.
    pub inspection: crate::add_project_plan::AddProjectInspection,
    /// The base new worktrees branch from when the folder stays on its branch.
    pub stay_base: String,
}

/// Probe `raw_path` for the add-project flows, returning a repository's facts or
/// the refusal; a folder that could not be added is offered for `git init` when
/// it could be. Blocking: canonicalize and several git calls.
pub fn probe_add_path(raw_path: &str, registered: &[String]) -> AddPathProbe {
    let path = match validate_add_path(raw_path, registered) {
        Ok(path) => path,
        Err(message) => {
            return match validate_init_path(raw_path, registered) {
                Ok(path) => AddPathProbe::Initable {
                    gitignore_candidates: crate::gitignore_seed::matched_candidates(&path)
                        .iter()
                        .map(|candidate| candidate.dir.to_string())
                        .collect(),
                    path,
                    add_refusal: message,
                },
                Err(_) => AddPathProbe::Refused(message),
            };
        }
    };
    let branch = match git::current_branch_opt(&path) {
        Ok(branch) => branch.unwrap_or_default(),
        Err(error) => return AddPathProbe::Refused(format!("{error:#}").into()),
    };
    let current = (!branch.is_empty()).then_some(branch.as_str());
    let inspection = crate::add_project_plan::AddProjectInspection {
        path_kind: git::repo_path_kind(&path),
        current_branch: current.map(str::to_string),
        branch_warning: current.and_then(|branch| git::branch_warning_kind(&path, branch)),
        // Only a confirmed unborn HEAD takes the initial-commit path; an
        // indeterminate result fails open rather than open the commit dialog.
        has_commits: git::repo_commit_state(&path) != git::CommitState::Unborn,
    };
    let stay_base = project_base_for_add(
        &path,
        current,
        crate::add_project_plan::DefaultCheckout::StayOnCurrent,
    )
    .into_branch();
    AddPathProbe::Repository(RepositoryProbe {
        path,
        branch,
        inspection,
        stay_base,
    })
}

/// The runtime project list a config reload builds from `store` and `config`, or
/// `None` when the database cannot be read. Blocking: off the engine thread.
pub fn reload_project_list(
    store: &crate::storage::SessionStore,
    config: &Config,
) -> Option<ReloadedProjects> {
    let read = store
        .load_projects()
        .and_then(|projects| Ok((projects, store.load_project_created_ats()?)));
    match read {
        Ok((projects, created_ats)) => {
            let deadline = Instant::now() + crate::folder_wait::START_WAIT;
            let (projects, late) = load_projects_until(&projects, &created_ats, config, deadline);
            Some(ReloadedProjects {
                projects,
                silent: late.into_iter().map(|late| late.project_id).collect(),
            })
        }
        Err(error) => {
            crate::logger::warn(&format!(
                "the config reload could not read the projects from the session database, so \
                 its worker hands back no project list: {error:#}"
            ));
            None
        }
    }
}

/// Convert SQLite `ProjectConfig` entries into runtime `Project` values, each with
/// its path expanded, provider resolved and current branch read; a missing path is flagged.
/// Blocking, for as long as the slowest folder takes.
pub fn load_projects<S: std::hash::BuildHasher>(
    project_configs: &[ProjectConfig],
    created_ats: &HashMap<String, chrono::DateTime<chrono::Utc>, S>,
    config: &Config,
) -> Vec<Project> {
    load_projects_with(project_configs, created_ats, config, Look::wait).0
}

/// The project list a config reload built, and the projects whose folder has
/// not answered yet, which the reload leaves as dux last knew them.
#[derive(Clone, Debug, PartialEq)]
pub struct ReloadedProjects {
    /// The runtime projects.
    pub projects: Vec<Project>,
    /// The ids of the projects whose folder has not answered yet.
    pub silent: Vec<String>,
}

/// [`load_projects`] that waits for the answers about every folder, git's
/// included, only until `deadline`: a project whose answers come later is
/// loaded from what the database holds, with its look returned beside it.
pub fn load_projects_until<S: std::hash::BuildHasher>(
    project_configs: &[ProjectConfig],
    created_ats: &HashMap<String, chrono::DateTime<chrono::Utc>, S>,
    config: &Config,
    deadline: Instant,
) -> (Vec<Project>, Vec<LateProject>) {
    load_projects_with(project_configs, created_ats, config, |look| {
        look.wait_until(deadline)
    })
}

/// [`load_projects_until`] for a start of dux, which keeps the late projects in
/// `start` and shares its one allowance with everything else it asks.
pub fn load_projects_at_start<S: std::hash::BuildHasher>(
    project_configs: &[ProjectConfig],
    created_ats: &HashMap<String, chrono::DateTime<chrono::Utc>, S>,
    config: &Config,
    start: &mut crate::engine::StartFolders,
) -> Vec<Project> {
    let (projects, late) =
        load_projects_until(project_configs, created_ats, config, start.deadline());
    start.await_projects(late);
    projects
}

/// [`load_projects_until`] that waits for nothing: each project takes what
/// `known` holds for it (nothing for a project `known` lacks), and every look
/// is returned beside it.
pub fn load_projects_later<S: std::hash::BuildHasher>(
    project_configs: &[ProjectConfig],
    created_ats: &HashMap<String, chrono::DateTime<chrono::Utc>, S>,
    config: &Config,
    known: &[Project],
) -> (Vec<Project>, Vec<LateProject>) {
    let (mut projects, late) =
        load_projects_with(project_configs, created_ats, config, |_| Late::Waiting);
    for project in &mut projects {
        if let Some(known) = known.iter().find(|known| known.id == project.id) {
            project.keep_what_was_known(known);
        }
    }
    (projects, late)
}

fn load_projects_with<S: std::hash::BuildHasher>(
    project_configs: &[ProjectConfig],
    created_ats: &HashMap<String, chrono::DateTime<chrono::Utc>, S>,
    config: &Config,
    answer: impl Fn(&Look<ProjectLook>) -> Late<ProjectLook>,
) -> (Vec<Project>, Vec<LateProject>) {
    // Every look begins before any is waited for.
    let looks: Vec<Option<LateProject>> = project_configs
        .iter()
        .map(|project| {
            expanded_or_written(project)
                .map(|path| LateProject::of(&project.id, path, project.leading_branch.as_deref()))
        })
        .collect();
    let mut late = Vec::new();
    let projects = project_configs
        .iter()
        .zip(looks)
        .map(|(project, looked)| {
            let look = match looked {
                None => Some(ProjectLook::unreadable()),
                Some(looked) => match answer(&looked.answer) {
                    Late::Answered(look) => Some(look),
                    Late::Waiting | Late::Never => {
                        late.push(looked);
                        None
                    }
                },
            };
            project_from(project, look, created_ats, config)
        })
        .collect();
    (projects, late)
}

impl Project {
    /// Take what reading the folder found from `known`, the same project as
    /// dux last knew it, for a list built without reading the folder.
    pub fn keep_what_was_known(&mut self, known: &Project) {
        self.current_branch.clone_from(&known.current_branch);
        self.branch_status = known.branch_status;
        self.path_missing = known.path_missing;
        if self.leading_branch.is_none() {
            self.leading_branch.clone_from(&known.leading_branch);
        }
    }
}

/// A project whose folder is being read, and the look that reads it.
#[derive(Clone, Debug)]
pub struct LateProject {
    /// The project's id.
    pub project_id: String,
    /// Its folder.
    pub path: PathBuf,
    /// What reading its folder finds, once it answers.
    pub answer: Look<ProjectLook>,
}

/// Whether reading a project's folder also reads the branch new worktrees start from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LeadingBranch {
    Stored,
    Unread,
}

/// The looks at projects' folders under way, by what each reads.
static PROJECT_LOOKS: crate::folder_wait::Looks<(PathBuf, LeadingBranch), ProjectLook> =
    crate::folder_wait::Looks::new();

impl LateProject {
    /// Read the folder of project `project_id`, or join the look reading it.
    pub(crate) fn of(project_id: &str, path: PathBuf, stored_leading: Option<&str>) -> Self {
        let leading = if stored_leading.is_some() {
            LeadingBranch::Stored
        } else {
            LeadingBranch::Unread
        };
        let read = path.clone();
        Self {
            project_id: project_id.to_string(),
            answer: PROJECT_LOOKS.ask(&(path.clone(), leading), move || {
                ProjectLook::of(&read, leading)
            }),
            path,
        }
    }
}

/// What reading a project's folder found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectLook {
    /// Whether the folder is gone, or is not a git repository.
    pub missing: bool,
    /// The branch its checkout is on, empty when none could be read.
    pub current_branch: String,
    /// The branch new worktrees start from, when it was asked for.
    pub leading_branch: Option<String>,
}

impl ProjectLook {
    /// Read the project folder at `path`, and its leading branch unless it is
    /// stored. Blocking: runs git.
    fn of(path: &Path, leading: LeadingBranch) -> Self {
        // Waited for first, so a silent folder holds one question to the disk.
        let gone = matches!(crate::folder_wait::look(path).wait(),
            Late::Answered(place) if !matches!(place.lead, FolderLead::Real(_)));
        let missing = gone || !git::is_git_repo(path);
        let current_branch = if missing {
            String::new()
        } else {
            match git::current_branch_opt(path) {
                Ok(branch) => branch.unwrap_or_default(),
                Err(error) => {
                    crate::logger::warn(&crate::format_whole!(
                        "could not read the checked-out branch of {}: {error:#}",
                        path.display()
                    ));
                    String::new()
                }
            }
        };
        let leading_branch = (leading == LeadingBranch::Unread && !missing).then(|| {
            leading_branch_for_project(
                path,
                (!current_branch.is_empty()).then_some(current_branch.as_str()),
            )
        });
        Self {
            missing,
            current_branch,
            leading_branch,
        }
    }

    /// A path that cannot be expanded, which reads as missing.
    fn unreadable() -> Self {
        Self {
            missing: true,
            current_branch: String::new(),
            leading_branch: None,
        }
    }
}

/// The project's path with env and tilde expansion, or `None` when it is unsafe or invalid.
fn expanded_or_written(project: &ProjectConfig) -> Option<PathBuf> {
    expand_path(&project.path).map(PathBuf::from)
}

/// The runtime project for `project`, from what reading its folder found, or
/// from the database alone when the folder has not answered (`look` is `None`).
fn project_from<S: std::hash::BuildHasher>(
    project: &ProjectConfig,
    look: Option<ProjectLook>,
    created_ats: &HashMap<String, chrono::DateTime<chrono::Utc>, S>,
    config: &Config,
) -> Project {
    let path = expanded_or_written(project).unwrap_or_else(|| PathBuf::from(&project.path));
    let look = look.unwrap_or(ProjectLook {
        missing: false,
        current_branch: String::new(),
        leading_branch: None,
    });
    let provider = project
        .default_provider
        .as_deref()
        .filter(|name| config.providers.commands.contains_key(*name))
        .map_or_else(|| config.default_provider(), ProviderKind::from_str);
    Project {
        id: project.id.clone(),
        name: project.name.clone().unwrap_or_else(|| {
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("project")
                .to_string()
        }),
        path: path.to_string_lossy().to_string(),
        explicit_default_provider: project
            .default_provider
            .as_deref()
            .map(ProviderKind::from_str),
        default_provider: provider,
        leading_branch: project.leading_branch.clone().or(look.leading_branch),
        auto_reopen_agents: project.auto_reopen_agents,
        startup_command: project.startup_command.clone(),
        env: project.env.clone(),
        current_branch: look.current_branch,
        branch_status: ProjectBranchStatus::Unknown,
        path_missing: look.missing,
        created_at: created_ats.get(&project.id).copied(),
    }
}

/// Says of each of a project's git worktrees who made it, which checkout it is,
/// which agent works in it and whether its folder is gone, the ones an agent can
/// be started in first. A bare repository's entry is left out: it is no working tree.
///
/// Who made a worktree is decided by [`worktree_maker`] from the worktrees dux
/// has a record of making, as [`DuxMadeWorktrees::read`] gathers them from
/// `sessions` and the session database. `projects` are every dux project, to
/// name another project's checkout. Blocking: it reads the session database and
/// looks at each folder.
pub fn classify_project_worktrees(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    projects: &[Project],
    worktrees: Vec<GitWorktree>,
) -> Vec<ProjectWorktreeEntry> {
    use crate::worker::{WorktreeCheckout, WorktreeHolder};

    let folders = DuxFolders::of(paths, &project.name);
    let dux_made = DuxMadeWorktrees::read(paths, &folders.dux, sessions, &project.id);
    let dux_folder = &folders.dux;
    let project_checkout_path = canonical_or_original(Path::new(&project.path));
    let holder_by_path = sessions
        .iter()
        .zip(&dux_made.agents)
        .map(|(session, real)| {
            (
                // The directory this agent occupies, canonical, so a symlinked
                // standalone folder still reads as occupied here.
                real.clone(),
                WorktreeHolder {
                    session_id: session.id.clone(),
                    name: session.display_label(),
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let other_project_by_path = projects
        .iter()
        .filter(|other| other.id != project.id)
        .map(|other| (resolve_path_key(&other.path), other.name.clone()))
        .collect::<HashMap<_, _>>();
    let listed = worktrees
        .into_iter()
        .filter(|worktree| worktree.role != git::WorktreeRole::Bare)
        .map(|worktree| (canonical_or_original(&worktree.path), worktree))
        .collect::<Vec<_>>();
    let nesting = |path: &Path| {
        if listed.iter().any(|(outer, _)| {
            outer.as_path() != path && outer.starts_with(dux_folder) && path.starts_with(outer)
        }) {
            Nesting::InsideAnother
        } else {
            Nesting::Alone
        }
    };

    let mut entries = listed
        .iter()
        .map(|(canonical_path, worktree)| {
            let made_by = worktree_maker(
                &folders,
                &dux_made,
                &worktree.path,
                canonical_path,
                nesting(canonical_path),
            );
            let checkout = if *canonical_path == project_checkout_path {
                Some(WorktreeCheckout::ThisProject)
            } else if let Some(name) = other_project_by_path.get(canonical_path) {
                Some(WorktreeCheckout::OtherProject { name: name.clone() })
            } else {
                (worktree.role == git::WorktreeRole::Main)
                    .then_some(WorktreeCheckout::MainWorkingTree)
            };
            ProjectWorktreeEntry {
                path: canonical_path.clone(),
                branch_name: worktree.label(),
                branch: worktree.branch_name.clone(),
                made_by,
                checkout,
                holder: holder_by_path.get(canonical_path).cloned(),
                folder: if canonical_path.starts_with(&folders.project) {
                    crate::worker::WorktreeFolder::ProjectFolder
                } else if canonical_path.starts_with(dux_folder) && canonical_path != dux_folder {
                    crate::worker::WorktreeFolder::ElsewhereInDuxFolder
                } else {
                    crate::worker::WorktreeFolder::OutsideDuxFolder
                },
                made_for_other: match (&made_by, dux_made.paths.get(canonical_path)) {
                    (crate::worker::WorktreeMaker::Dux, Some(MadeFor::OtherProject(name))) => {
                        Some(name.clone())
                    }
                    _ => None,
                },
                folder_gone: worktree.prunable || !canonical_path.is_dir(),
                locked: worktree.locked,
            }
        })
        .collect::<Vec<_>>();

    entries.sort_by(|a, b| {
        a.is_selectable()
            .cmp(&b.is_selectable())
            .reverse()
            .then_with(|| a.is_project_checkout().cmp(&b.is_project_checkout()))
            .then_with(|| {
                a.branch_name
                    .to_lowercase()
                    .cmp(&b.branch_name.to_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });
    entries
}

/// dux's worktree folder and its folder for one project, where each really is,
/// and the worktree folder as dux's paths spell it.
struct DuxFolders {
    /// The worktree folder as dux's paths spell it, which a path git records
    /// may follow instead of the real one.
    dux_spelled: PathBuf,
    /// Where the worktree folder really is.
    dux: PathBuf,
    /// Where the project's folder in it really is.
    project: PathBuf,
}

impl DuxFolders {
    fn of(paths: &DuxPaths, project_name: &str) -> Self {
        Self {
            dux_spelled: paths.worktrees_root.components().collect(),
            dux: canonical_or_original(&paths.worktrees_root),
            project: canonical_or_original(&paths.worktrees_root.join(project_name)),
        }
    }
}

/// Whether a worktree lies inside another worktree in dux's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nesting {
    /// It lies inside no other.
    Alone,
    /// It lies inside another.
    InsideAnother,
}

/// The worktrees dux has a record of making, where each really is: those the session database
/// records dux created that are present or being removed while the folder there is still the
/// one dux recorded, and its agents' worktrees in memory that the database has no record of;
/// the paths at which dux cannot tell, because a live record there names another folder or
/// one that could not be read; and the paths where dux made a worktree that is gone.
struct DuxMadeWorktrees {
    /// The real paths, each with the project dux made it for.
    paths: HashMap<PathBuf, MadeFor>,
    /// The real paths of the worktrees dux has a live record at but cannot tell it made, each
    /// with why.
    doubted: HashMap<PathBuf, crate::worker::MakerDoubt>,
    /// The real paths where dux made a worktree once whose record is gone.
    once: std::collections::HashSet<PathBuf>,
    /// Whether the session database could be read; without it, a worktree that
    /// looks like the person's may still be one dux made.
    complete: bool,
    /// The folder of each agent the listing was given, in its order, the real one when a
    /// look answered in time.
    agents: Vec<PathBuf>,
}

/// The project dux made a worktree for, as the one a listing is of sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MadeFor {
    /// The project listed, or one dux no longer has.
    ThisProject,
    /// Another project dux has, by its name.
    OtherProject(String),
}

/// The name of each project the session database has, by id; `None` for one it names by no
/// name or folder.
type ProjectNames = HashMap<String, Option<String>>;

/// What a record of a worktree dux created says of the folder at one of its paths now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MadeHere {
    /// The worktree dux made is there, or its folder is gone with the record still present.
    Made,
    /// The record is present, and the folder there now is another one.
    Other,
    /// The record says the worktree dux made there is gone.
    Gone,
    /// The folder could not be read in time.
    Unread,
}

/// A worktree dux has a record of making: where, for which project, and what is there now.
struct MadeRecord {
    /// Its path, the real one when a look found a folder there.
    path: PathBuf,
    project_id: String,
    project_name: Option<String>,
    here: MadeHere,
}

impl DuxMadeWorktrees {
    /// The records of `sessions` and the session database at `paths`, as the
    /// listing of project `project_id` sees them, with dux's worktree folder really at
    /// `dux_root`; no database file means nothing was recorded there. Blocking for
    /// [`crate::folder_wait::START_WAIT`] at most on the folders it looks at.
    fn read(
        paths: &DuxPaths,
        dux_root: &Path,
        sessions: &[AgentSession],
        project_id: &str,
    ) -> Self {
        let agents: Vec<PathBuf> = sessions
            .iter()
            .map(|session| PathBuf::from(session.directory()))
            .collect();
        let (complete, stored, agents, projects) =
            match recorded_in_database(paths, dux_root, &agents) {
                Ok((stored, agents, projects)) => (true, stored, agents, projects),
                Err(err) => {
                    crate::logger::warn(&format!(
                        "could not read the worktrees dux made from {}: {err:#}",
                        paths.sessions_db_path.display()
                    ));
                    (false, Vec::new(), real_paths(&agents), HashMap::new())
                }
            };
        let made_for = |made_for_id: &str, name: Option<String>| match projects.get(made_for_id) {
            Some(known) if made_for_id != project_id => MadeFor::OtherProject(
                known
                    .clone()
                    .or(name)
                    .unwrap_or_else(|| made_for_id.to_string()),
            ),
            Some(_) | None => MadeFor::ThisProject,
        };
        let mut made = HashMap::new();
        let mut doubted = HashMap::new();
        let mut once = std::collections::HashSet::new();
        for record in stored {
            if record.path.as_os_str().is_empty() {
                continue;
            }
            let path = record.path;
            match record.here {
                MadeHere::Made => {
                    made.insert(path, made_for(&record.project_id, record.project_name));
                }
                MadeHere::Unread => {
                    doubted.insert(path, crate::worker::MakerDoubt::FolderUnread);
                }
                MadeHere::Other => {
                    doubted
                        .entry(path)
                        .or_insert(crate::worker::MakerDoubt::MadeHereOnce);
                }
                MadeHere::Gone => {
                    once.insert(path);
                }
            }
        }
        doubted.retain(|path, _| !made.contains_key(path));
        // An agent's worktree whose record was not written yet, or could not be read.
        for (managed, path) in sessions
            .iter()
            .zip(&agents)
            .filter_map(|(session, path)| Some((session.workspace.as_managed()?, path)))
            .filter(|(managed, _)| !managed.worktree_path.is_empty())
        {
            if !doubted.contains_key(path) && !once.contains(path) {
                made.entry(path.clone())
                    .or_insert_with(|| made_for(&managed.project_id, None));
            }
        }
        Self {
            paths: made,
            doubted,
            once,
            complete,
            agents,
        }
    }
}

/// Every worktree the session database at `paths` records dux created, present, being removed
/// or gone, by its path and by its place in dux's worktree folder, really at `dux_root`, which
/// still leads to it after that folder moved, each with what is there now: a folder that is not
/// the one dux recorded, or a record that is gone, is one dux made there once; with each of
/// `agents`, the agents' folders, and the name of each project the database has, by
/// id. A record that is gone is not looked at; the others and `agents` are looked at together,
/// waiting [`crate::folder_wait::START_WAIT`] at most in all, and each path a look answered is
/// the real one. Blocking.
fn recorded_in_database(
    paths: &DuxPaths,
    dux_root: &Path,
    agents: &[PathBuf],
) -> anyhow::Result<(Vec<MadeRecord>, Vec<PathBuf>, ProjectNames)> {
    let db = &paths.sessions_db_path;
    if !db.try_exists()? {
        return Ok((Vec::new(), real_paths(agents), HashMap::new()));
    }
    let store = crate::storage::SessionStore::open_live(db)?;
    let projects = store
        .load_projects()?
        .into_iter()
        .map(|project| {
            let name = project.name.clone().or_else(|| {
                Path::new(&project.path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string)
            });
            (project.id, name)
        })
        .collect();
    let mut records = Vec::new();
    let mut looked_at = Vec::new();
    for made in store.dux_made_worktrees()? {
        let at = std::iter::once(PathBuf::from(&made.path))
            .chain(made.path_in_root.as_ref().map(|place| dux_root.join(place)));
        for path in at {
            if !made.gone {
                looked_at.push((records.len(), made.identity));
            }
            records.push(MadeRecord {
                path,
                project_id: made.project_id.clone(),
                project_name: made.project_name.clone(),
                here: MadeHere::Gone,
            });
        }
    }
    let asked: Vec<_> = looked_at
        .iter()
        .map(|(at, identity)| (records[*at].path.clone(), *identity))
        .chain(agents.iter().map(|path| (path.clone(), None)))
        .collect();
    let mut found =
        crate::leftover_folders::recorded_folders_within(&asked, crate::folder_wait::START_WAIT)
            .into_iter();
    for ((at, _), (folder, real)) in looked_at.iter().zip(found.by_ref()) {
        let record = &mut records[*at];
        record.here = made_here(folder);
        if let Some(real) = real {
            record.path = real;
        }
    }
    let agents = agents
        .iter()
        .zip(found)
        .map(|(path, (_, real))| real.unwrap_or_else(|| path.clone()))
        .collect();
    Ok((records, agents, projects))
}

/// Each of `paths` as it really is, when a look answers within
/// [`crate::folder_wait::START_WAIT`] in all, else as it is. Blocking for that long at most.
fn real_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let asked: Vec<_> = paths.iter().map(|path| (path.clone(), None)).collect();
    crate::leftover_folders::recorded_folders_within(&asked, crate::folder_wait::START_WAIT)
        .into_iter()
        .zip(paths)
        .map(|((_, real), path)| real.unwrap_or_else(|| path.clone()))
        .collect()
}

/// What a look that found `folder` against the identity dux recorded for the worktree it made
/// there says: one with no recorded identity is trusted, and nothing there is a worktree whose
/// folder is gone.
fn made_here(folder: crate::leftover_folders::RecordedFolder) -> MadeHere {
    use crate::leftover_folders::RecordedFolder;
    match folder {
        RecordedFolder::Same | RecordedFolder::Missing => MadeHere::Made,
        RecordedFolder::Other => MadeHere::Other,
        RecordedFolder::Unread => MadeHere::Unread,
    }
}

/// Who made the worktree git records at `listed`, which really is at `canonical`
/// and lies as `nesting` says.
///
/// A path that leads through a link into or out of dux's folder is in doubt. A
/// worktree dux has a record of making is dux's, wherever it lies, and one at a path where a
/// live record of dux's names another folder, or a folder that could not be read, is in
/// doubt, wherever it lies. Outside dux's folder it is the person's. In dux's
/// folder, inside another worktree, it is the person's unless an older dux could have named
/// the folder so; anywhere else there dux cannot tell, and says so of a path where it made a
/// worktree that is gone. Without the records, a worktree that
/// looks like the person's, or lies alone in the project's folder, is in doubt because the
/// records went unread.
fn worktree_maker(
    folders: &DuxFolders,
    dux_made: &DuxMadeWorktrees,
    listed: &Path,
    canonical: &Path,
    nesting: Nesting,
) -> crate::worker::WorktreeMaker {
    use crate::worker::{MakerDoubt, WorktreeMaker};
    let spelled = listed.components().collect::<PathBuf>();
    let named_in_dux =
        spelled.starts_with(&folders.dux_spelled) || spelled.starts_with(&folders.dux);
    let really_in_dux = canonical.starts_with(&folders.dux);
    if named_in_dux != really_in_dux {
        return WorktreeMaker::Unknown(MakerDoubt::ThroughLink);
    }
    if dux_made.paths.contains_key(canonical) {
        return WorktreeMaker::Dux;
    }
    if let Some(doubt) = dux_made.doubted.get(canonical) {
        return WorktreeMaker::Unknown(*doubt);
    }
    let persons = if dux_made.complete {
        WorktreeMaker::Person
    } else {
        WorktreeMaker::Unknown(MakerDoubt::RecordsUnread)
    };
    if !really_in_dux {
        return persons;
    }
    match canonical.strip_prefix(&folders.project) {
        Ok(_) if nesting == Nesting::Alone && !dux_made.complete => {
            WorktreeMaker::Unknown(MakerDoubt::RecordsUnread)
        }
        Ok(relative)
            if nesting == Nesting::InsideAnother && !could_be_an_older_duxs_folder(relative) =>
        {
            persons
        }
        Ok(_) | Err(_) if dux_made.once.contains(canonical) => {
            WorktreeMaker::Unknown(MakerDoubt::MadeHereOnce)
        }
        Ok(_) | Err(_) => WorktreeMaker::Unknown(MakerDoubt::InDuxFolder),
    }
}

/// Whether `relative`, a folder's path under dux's folder for a project, is a
/// name an older dux could have given a worktree's folder: an agent's name with
/// its slashes kept, so more than one part, none starting with a dot.
fn could_be_an_older_duxs_folder(relative: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let parts = relative.components().collect::<Vec<_>>();
    parts.len() > 1
        && parts.iter().all(|part| match part {
            std::path::Component::Normal(name) => !name.as_bytes().starts_with(b"."),
            std::path::Component::RootDir
            | std::path::Component::CurDir
            | std::path::Component::ParentDir
            | std::path::Component::Prefix(_) => false,
        })
}

/// Why no agent was started in the worktree at `path` of project `project_name`,
/// as one sentence that says what the person can do.
pub fn worktree_unavailable_prose(
    reason: &crate::worker::WorktreeUnavailable,
    path: &Path,
    project_name: &str,
) -> crate::prose::Prose {
    use crate::prose::Prose;
    use crate::worker::{MakerDoubt, WorktreeUnavailable};

    let path = path.to_string_lossy();
    let worktree = || Prose::new().text("Worktree ").name(path.as_ref());
    match reason {
        WorktreeUnavailable::ProjectCheckout => worktree()
            .text(" is the checkout of project ")
            .quoted(project_name)
            .text(
                " itself, so dux did not start an agent in it. Pick a worktree of the project \
                 instead.",
            ),
        WorktreeUnavailable::OtherProjectCheckout { name } => worktree()
            .text(" is the checkout of project ")
            .quoted(name.as_str())
            .text(
                ", so dux did not start an agent of another project in it. Start the agent in \
                 that project instead.",
            ),
        WorktreeUnavailable::MainWorkingTree => worktree().text(
            " is the repository's main working tree, so dux did not start an agent in it. Pick \
             one of its linked worktrees instead.",
        ),
        WorktreeUnavailable::HeldByAgent(holder) => Prose::new()
            .text("Agent ")
            .quoted(holder.name.as_str())
            .text(" already works in worktree ")
            .name(path.as_ref())
            .text(
                ", so dux did not start a second agent in it. Open that agent, or pick another \
                 worktree.",
            ),
        WorktreeUnavailable::OutsideProjectFolder => worktree()
            .text(" is one dux made, but not in its worktree folder for project ")
            .quoted(project_name)
            .text(
                ", so dux did not start an agent of that project in it. Pick another worktree \
                 of the project.",
            ),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::InDuxFolder) => worktree()
            .text(
                " is in dux's own worktree folder, and dux cannot tell whether it made it, so \
                 it did not start an agent in it. If you made the worktree, move it out of that \
                 folder with ",
            )
            .name("git worktree move")
            .text(", then try again."),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::ThroughLink) => worktree()
            .text(
                " is reached through a link into or out of dux's own worktree folder, so dux \
                 cannot tell whether it made it and did not start an agent in it. If you made \
                 the worktree, move it to a folder no link leads to with ",
            )
            .name("git worktree move")
            .text(", then try again."),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::RecordsUnread) => Prose::new()
            .text(
                "dux could not read its records of the worktrees it made, so it cannot tell \
                 whether it made worktree ",
            )
            .name(path.as_ref())
            .text(" and did not start an agent in it. Try again; ")
            .name("dux.log")
            .text(" says what went wrong."),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::MadeHereOnce) => worktree()
            .text(
                " is where dux once made a worktree, and dux cannot tell who made the one there \
                 now, so it did not start an agent in it. If you made the worktree, move it to \
                 another folder with ",
            )
            .name("git worktree move")
            .text(", then try again."),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::FolderUnread) => Prose::new()
            .text("dux could not read the folder of worktree ")
            .name(path.as_ref())
            .text(
                ", so it cannot tell whether it made it and did not start an agent in it. Check \
                 that the drive or network share it is on is connected, then try again.",
            ),
        WorktreeUnavailable::FolderGone => worktree()
            .text(
                " has no folder any more, so dux did not start an agent in it. Bring the folder \
             back, or make git forget that one worktree by running ",
            )
            .name(format!(
                "git worktree remove {}",
                crate::shell_quote::single_quote(&path)
            ))
            .text(" in the project folder."),
        WorktreeUnavailable::NoBranch => {
            crate::route_checks::no_branch_checked_out_prose(path.as_ref())
        }
    }
}

/// Why no agent may be started in a worktree, as the caption of its row in a
/// list of the project's worktrees.
pub fn worktree_unavailable_caption(
    reason: &crate::worker::WorktreeUnavailable,
) -> crate::prose::Prose {
    use crate::prose::Prose;
    use crate::worker::{MakerDoubt, WorktreeUnavailable};

    match reason {
        WorktreeUnavailable::ProjectCheckout => {
            Prose::new().text("This is the project's own checkout.")
        }
        WorktreeUnavailable::OtherProjectCheckout { name } => Prose::new()
            .text("This is the checkout of project ")
            .quoted(name.as_str())
            .text("."),
        WorktreeUnavailable::MainWorkingTree => {
            Prose::new().text("This is the repository's main working tree.")
        }
        WorktreeUnavailable::HeldByAgent(holder) => Prose::new()
            .text("Agent ")
            .quoted(holder.name.as_str())
            .text(" already works in it."),
        WorktreeUnavailable::OutsideProjectFolder => {
            Prose::new().text("dux made it, but outside its worktree folder for this project.")
        }
        WorktreeUnavailable::MakerUnknown(MakerDoubt::InDuxFolder) => Prose::new().text(
            "dux cannot tell who made it: it is in dux's own worktree folder, and dux has no \
             record of making it.",
        ),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::ThroughLink) => Prose::new().text(
            "dux cannot tell who made it: it is reached through a link into or out of dux's own \
             worktree folder.",
        ),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::RecordsUnread) => Prose::new().text(
            "dux cannot tell who made it: dux could not read its records of the worktrees it \
             made.",
        ),
        WorktreeUnavailable::MakerUnknown(MakerDoubt::MadeHereOnce) => {
            Prose::new().text("dux made a worktree here once, and cannot tell who made this one.")
        }
        WorktreeUnavailable::MakerUnknown(MakerDoubt::FolderUnread) => Prose::new().text(
            "dux cannot tell who made it: dux made a worktree here, and this folder did not \
             answer when dux looked.",
        ),
        WorktreeUnavailable::FolderGone => Prose::new().text("Its folder is gone."),
        WorktreeUnavailable::NoBranch => Prose::new().text("It has no branch checked out."),
    }
}

/// The note on an agent started in the person's own worktree at `path`, on
/// `branch`: dux leaves the worktree as it is, so anything else working in it
/// conflicts with the agent, and the project's `startup_command`, when it has
/// one, is not run there.
pub fn external_worktree_note_prose(
    path: &str,
    branch: &str,
    startup_command: Option<&str>,
) -> crate::prose::Prose {
    let has_startup_command = startup_command.is_some_and(|command| !command.trim().is_empty());
    let note = crate::prose::Prose::new()
        .text("Worktree ")
        .name(path)
        .text(" and its branch ")
        .quoted(branch)
        .text(
            " are your own: dux did not create them and will not remove them. The agent works \
             in the folder as it is, so anything else working there, such as another tool, an \
             editor or an agent outside dux, would conflict with it.",
        );
    if has_startup_command {
        note.text(
            " dux does not run the project's startup command in it; run the command yourself \
             if the worktree needs it.",
        )
    } else {
        note
    }
}

pub(crate) fn run_project_branch_status_job(project: Project, worker_tx: &Sender<WorkerEvent>) {
    let repo_path = PathBuf::from(&project.path);
    // Use current_branch_opt so a detached HEAD is treated as "no current
    // branch" (empty string) rather than a hard error.
    let result = git::current_branch_opt(&repo_path)
        .map(|opt_branch| {
            let branch = opt_branch.unwrap_or_default();
            let branch_status = if let Some(leading_branch) = project.leading_branch.as_deref() {
                if branch == leading_branch {
                    ProjectBranchStatus::Leading
                } else {
                    ProjectBranchStatus::NotLeading
                }
            } else {
                let warning_kind = git::branch_warning_kind(&repo_path, &branch);
                git::branch_status_from_warning(warning_kind.as_ref())
            };
            (branch, branch_status)
        })
        // Only dux.log's debug level reads this, so it keeps git's words whole
        // and writes nothing more on every poll.
        .map_err(|err| crate::command_output::with_whole_output(|| format!("{err:#}")));
    let _ = worker_tx.send(WorkerEvent::ProjectBranchStatusReady {
        project_id: project.id,
        result,
    });
}

/// Works out on the calling worker thread which branch the project's checkout is on and whether it
/// is the default, and reports it to `worker_tx`.
pub fn run_checkout_project_default_branch_inspection_job(
    project: Project,
    worker_tx: &Sender<WorkerEvent>,
    status_op_id: Option<String>,
) {
    let repo_path = PathBuf::from(&project.path);
    // Use current_branch_opt so a detached HEAD is treated as "no current
    // branch" (empty string) rather than a hard error.
    let result = git::current_branch_opt(&repo_path)
        .map(|opt_branch| {
            let branch = opt_branch.unwrap_or_default();
            // The remote's default wins over the stored base, so "check out the
            // default" does not check the stored feature branch out again.
            let target = git::remote_default_branch(&repo_path).or_else(|| {
                match git::has_origin_remote(&repo_path) {
                    Ok(false) => project.leading_branch.clone(),
                    Ok(true) | Err(_) => None,
                }
            });
            let warning_kind = match target {
                Some(target) if branch == target => None,
                Some(target) => Some(BranchWarningKind::Known {
                    default_branch: target,
                }),
                None => git::branch_warning_kind(&repo_path, &branch),
            };
            (branch, warning_kind)
        })
        .map_err(|err| format!("{err:#}"));
    let _ = worker_tx.send(WorkerEvent::CheckoutProjectDefaultBranchInspected {
        project,
        result,
        status_op_id,
    });
}

/// Run `git switch <target_branch>` in the source repo and report the outcome as
/// `NonDefaultBranchCheckoutCompleted`. Shared by the TUI and the web.
pub fn run_add_project_checkout_job(
    action: NonDefaultBranchAction,
    target_branch: String,
    worker_tx: &Sender<WorkerEvent>,
    status_op_id: Option<String>,
    guard: &crate::checkout_move::CheckoutMoveGuard,
) {
    let path = action.repo_path().to_string();
    let result =
        git::switch_branch(Path::new(&path), &target_branch, guard).map_err(|e| format!("{e:#}"));
    let _ = worker_tx.send(WorkerEvent::NonDefaultBranchCheckoutCompleted {
        action,
        target_branch,
        result,
        status_op_id,
    });
}

/// Run a checkout job so that a panic is logged and turned into a failed
/// `NonDefaultBranchCheckoutCompleted`, the event that resolves the keyed busy.
pub fn run_checkout_job_reporting_panics(
    action: NonDefaultBranchAction,
    target_branch: String,
    worker_tx: Sender<WorkerEvent>,
    status_op_id: Option<String>,
    job: impl FnOnce(NonDefaultBranchAction, String, Sender<WorkerEvent>, Option<String>),
) {
    use std::panic::AssertUnwindSafe;
    let tx_panic = worker_tx.clone();
    let action_panic = action.clone();
    let branch_panic = target_branch.clone();
    let op_id_panic = status_op_id.clone();
    if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
        job(action, target_branch, worker_tx, status_op_id);
    })) {
        let reason = crate::engine::format_panic_payload(&*payload);
        crate::logger::error(&format!(
            "non-default-branch-checkout worker panicked: {reason}"
        ));
        let _ = tx_panic.send(WorkerEvent::NonDefaultBranchCheckoutCompleted {
            action: action_panic,
            target_branch: branch_panic,
            result: Err(format!("Worker panicked: {reason}")),
            status_op_id: op_id_panic,
        });
    }
}

/// Create an empty initial commit in the (unborn) source repo and report the outcome
/// as `InitialCommitCreated`. Shared by the TUI and the web.
pub fn run_create_initial_commit_job(
    mut add: crate::worker::InitialCommitAdd,
    worker_tx: &Sender<WorkerEvent>,
    status_op_id: Option<String>,
) {
    let result = match git::create_initial_commit(Path::new(&add.path)) {
        Ok(committed_branch) => {
            // Persist the branch the commit landed on; an empty one falls back to
            // "main", since agent creation needs a real leading branch.
            let branch_opt = (!committed_branch.is_empty()).then_some(committed_branch.as_str());
            add.leading_branch = leading_branch_for_project(Path::new(&add.path), branch_opt);
            add.branch = committed_branch;
            Ok(())
        }
        Err(e) => Err(format!("{e:#}").into()),
    };
    let _ = worker_tx.send(WorkerEvent::InitialCommitCreated {
        add,
        result,
        status_op_id,
    });
}

/// `git init`, seed a starter `.gitignore`, create the initial commit, and report as
/// `InitialCommitCreated`. Shared by the TUI and the web.
pub fn run_init_repo_job(
    add: crate::worker::InitialCommitAdd,
    worker_tx: &Sender<WorkerEvent>,
    status_op_id: Option<String>,
) {
    let (add, result) = init_repo_and_commit(add, git::create_initial_commit);
    let _ = worker_tx.send(WorkerEvent::InitialCommitCreated {
        add,
        result,
        status_op_id,
    });
}

/// Seam-friendly body of [`run_init_repo_job`]; `commit` is injected so a test can
/// set a local git identity first, without touching global git config.
pub(crate) fn init_repo_and_commit(
    mut add: crate::worker::InitialCommitAdd,
    commit: impl Fn(&Path) -> anyhow::Result<String>,
) -> (
    crate::worker::InitialCommitAdd,
    Result<(), crate::status_text::StatusText>,
) {
    let path = PathBuf::from(&add.path);
    // Re-classify at execution time (validation-to-worker races). Gates fail
    // open on Indeterminate; this front-runs a mutation, so it fails closed.
    match git::repo_path_kind(&path) {
        git::RepoPathKind::NotARepo => {
            if let Err(e) = git::init_repo(&path) {
                return (add, Err(format!("{e:#}").into()));
            }
            add.initialized_repo = true;
        }
        // Already a repo (an init raced in, or a re-dispatch): idempotent,
        // skip the init and proceed to seed + commit.
        git::RepoPathKind::WorkTreeRoot | git::RepoPathKind::BareRoot => {}
        git::RepoPathKind::InsideWorkTree { root } => {
            return (
                add,
                Err(
                    crate::add_project_prose::inside_git_repository_refusing_init_prose(
                        &path, &root,
                    )
                    .into(),
                ),
            );
        }
        git::RepoPathKind::InsideGitDir { .. } => {
            return (
                add,
                Err(
                    crate::add_project_prose::inside_git_directory_refusing_init_prose(&path)
                        .into(),
                ),
            );
        }
        git::RepoPathKind::Indeterminate => {
            return (
                add,
                Err(
                    crate::add_project_prose::undetermined_repository_refusing_init_prose(&path)
                        .into(),
                ),
            );
        }
    }
    // Seed failure is a warning, not fatal: aborting would leave an unborn repo
    // with no natural retry.
    match crate::gitignore_seed::seed_gitignore(&path) {
        Ok(true) => add.seeded_gitignore = true,
        Ok(false) => {}
        Err(e) => {
            let dirs = crate::gitignore_seed::matched_candidates(&path)
                .iter()
                .map(|c| c.dir)
                .collect::<Vec<_>>()
                .join(", ");
            add.seed_warning = Some(format!(
                "Initialized the repository at {} but couldn't write its starter .gitignore: {e:#}. Add a .gitignore covering {dirs} before creating an agent, or the agent's worktree will copy those directories.",
                path.display()
            ));
        }
    }
    match commit(&path) {
        Ok(committed_branch) => {
            // Same branch/leading-branch rewrite as `run_create_initial_commit_job`:
            // persist the branch the commit actually landed on.
            let branch_opt = (!committed_branch.is_empty()).then_some(committed_branch.as_str());
            add.leading_branch = leading_branch_for_project(&path, branch_opt);
            add.branch = committed_branch;
            (add, Ok(()))
        }
        Err(e) => {
            let message = format!(
                "Initialized the repository at {}, but couldn't create the initial commit: {e:#}. The folder is now a git repository; re-add it and dux will offer to create the initial commit.",
                path.display()
            );
            (add, Err(message.into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;

    use chrono::Utc;
    use tempfile::tempdir;

    use super::*;

    use crate::config::Config;
    use crate::model::{ProviderKind, SessionStatus};

    /// A worktree whose folder is gone is cleared from git's list alone, by the command that
    /// names its path, quoted for a shell, never by a prune of every worktree whose folder is
    /// not there at that moment.
    #[test]
    fn a_worktree_with_its_folder_gone_names_the_one_worktree_step() {
        let said = worktree_unavailable_prose(
            &crate::worker::WorktreeUnavailable::FolderGone,
            Path::new("/work/my trees/feat"),
            "app",
        )
        .plain();

        assert!(
            said.contains("git worktree remove '/work/my trees/feat'"),
            "{said}"
        );
        assert!(!said.contains("prune"), "{said}");
    }

    /// A database the reload cannot read its projects from hands back no list:
    /// the terminal UI keeps the list on screen and asks for another reload,
    /// and `dux server` builds the list when the reload applies.
    #[test]
    fn a_reload_list_that_cannot_be_read_leaves_the_list_on_screen_and_to_the_apply() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("sessions.sqlite3");
        let store = crate::storage::SessionStore::open(&db).unwrap();
        assert_eq!(
            reload_project_list(&store, &Config::default()),
            Some(ReloadedProjects {
                projects: Vec::new(),
                silent: Vec::new(),
            })
        );
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("drop table projects")
            .unwrap();
        assert_eq!(reload_project_list(&store, &Config::default()), None);
    }

    /// A project `id` at `path`, as `[[projects]]` writes it.
    fn project_at(id: &str, path: &Path) -> ProjectConfig {
        ProjectConfig {
            id: id.to_string(),
            path: path.to_string_lossy().into_owned(),
            name: Some(id.to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        }
    }

    /// A repository at `path` with one commit on `trunk`.
    fn repo_on_trunk(path: &Path) {
        fs::create_dir_all(path).unwrap();
        for args in [
            &["init", "--quiet", "-b", "trunk"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.invalid",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "x",
            ][..],
        ] {
            let ran = std::process::Command::new("git")
                .args(args)
                .current_dir(path)
                .status()
                .unwrap();
            assert!(ran.success());
        }
    }

    /// A config reload, which the commands that change the config wait for,
    /// finishes while one project's folder sits on a drive that stopped
    /// answering: the other project reads its branch, and the silent one is
    /// named so the engine keeps what it knew of it. The drive is a stand-in
    /// that holds every look dux takes at the folder, not a mount.
    #[test]
    fn a_reload_goes_on_without_a_project_folder_that_does_not_answer() {
        let dir = tempdir().unwrap();
        let (alive, dead) = (dir.path().join("alive"), dir.path().join("dead"));
        repo_on_trunk(&alive);
        repo_on_trunk(&dead);
        let db = dir.path().join("sessions.sqlite3");
        let store = crate::storage::SessionStore::open(&db).unwrap();
        store
            .upsert_project(&project_at("p-alive", &alive))
            .unwrap();
        store.upsert_project(&project_at("p-dead", &dead)).unwrap();
        drop(store);

        let silenced = crate::folder_wait::silence(&dead);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reload = std::thread::spawn(move || {
            let store = crate::storage::SessionStore::open_live(&db).unwrap();
            let reloaded = reload_project_list(&store, &Config::default());
            let _ = done_tx.send(());
            reloaded
        });
        if done_rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .is_err()
        {
            drop(silenced);
            let _ = reload.join();
            panic!("the reload waited for the project folder that does not answer");
        }
        let reloaded = reload.join().unwrap().expect("a list");
        drop(silenced);
        assert_eq!(reloaded.silent, vec!["p-dead".to_string()]);
        let alive = reloaded
            .projects
            .iter()
            .find(|project| project.id == "p-alive")
            .expect("listed");
        assert_eq!(alive.current_branch, "trunk");
    }

    /// A start does not wait for a git that hangs where the folder itself
    /// answers at once: the project is loaded without its branch, and the read
    /// still under way brings it. A pipe in place of the repository's config
    /// holds a real git; a mount that answers stats from a cache does the same.
    #[test]
    fn a_start_goes_on_without_a_project_whose_git_hangs() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("slow");
        repo_on_trunk(&repo);
        let hangs = crate::folder_wait::GitHangs::at(&repo);
        let began = Instant::now();
        let mut start = crate::engine::StartFolders::default();
        let projects = load_projects_at_start(
            &[project_at("p-slow", &repo)],
            &HashMap::new(),
            &Config::default(),
            &mut start,
        );
        assert!(began.elapsed() < std::time::Duration::from_secs(4));
        assert!(!projects[0].path_missing);
        assert_eq!(projects[0].current_branch, "");
        let late = LateProject::of("p-slow", repo, None);
        drop(hangs);
        let Late::Answered(look) = late.answer.wait() else {
            panic!("the read ended without an answer");
        };
        assert_eq!(look.current_branch, "trunk");
        assert_eq!(look.leading_branch.as_deref(), Some("trunk"));
    }

    fn checkout_action() -> NonDefaultBranchAction {
        NonDefaultBranchAction::AddProject {
            path: "/nowhere/repo".to_string(),
            name: "repo".to_string(),
            leading_branch: "main".to_string(),
        }
    }

    /// The add and init refusals name the folder, and the repository it sits
    /// in, as chips: both surfaces draw them instead of the plain spelling's
    /// bare names, which is what the terminal UI's dialog and the browser's
    /// toast show.
    #[test]
    fn the_add_and_init_refusals_name_their_folders_as_chips() {
        use crate::prose::ProseSegment;

        fn chips(status: &crate::status_text::StatusText) -> Vec<String> {
            status
                .segments()
                .expect("built from parts")
                .iter()
                .filter_map(|segment| match segment {
                    ProseSegment::Name { name, .. } => Some(name.clone()),
                    ProseSegment::Text(_) => None,
                })
                .collect()
        }

        let root = tempdir().expect("repository root");
        let repository = crate::engine::test_support::repo(root.path());
        let nested = repository.join("nested");
        fs::create_dir_all(&nested).expect("nested folder");
        let nested = std::fs::canonicalize(&nested).expect("canonical nested");
        let repository = std::fs::canonicalize(&repository).expect("canonical repository");

        let inside = validate_add_path(nested.to_str().unwrap(), &[])
            .expect_err("a folder inside a repository is refused");
        assert_eq!(
            chips(&inside),
            vec![
                nested.display().to_string(),
                repository.display().to_string(),
                repository.display().to_string(),
            ],
            "the folder and the repository it sits in are chips"
        );

        let inside_init = validate_init_path(nested.to_str().unwrap(), &[])
            .expect_err("a folder inside a repository is refused");
        assert_eq!(
            chips(&inside_init),
            vec![
                nested.display().to_string(),
                repository.display().to_string(),
                repository.display().to_string(),
            ]
        );

        let missing = root.path().join("gone");
        let not_a_repository = validate_add_path(missing.to_str().unwrap(), &[])
            .expect_err("a missing folder is refused");
        assert_eq!(
            not_a_repository.message(),
            format!("{} is not a git repository.", missing.display())
        );
        assert_eq!(
            chips(&not_a_repository),
            vec![missing.display().to_string()]
        );

        let file = root.path().join("a-file");
        fs::write(&file, "x").expect("write a file");
        let not_a_folder =
            validate_init_path(file.to_str().unwrap(), &[]).expect_err("a file is refused");
        assert_eq!(
            chips(&not_a_folder),
            vec![file.display().to_string()],
            "the typed path is a chip"
        );
    }

    /// A checkout worker that panics must still answer: the chain's in-flight
    /// key and its keyed busy are released only by the completion event, so a
    /// silent panic would wedge every later request for that repository.
    #[test]
    fn a_panicking_checkout_job_still_reports_a_failed_completion() {
        let (tx, rx) = mpsc::channel();
        run_checkout_job_reporting_panics(
            checkout_action(),
            "main".to_string(),
            tx,
            Some("op-7".to_string()),
            |_, _, _, _| panic!("the switch blew up"),
        );
        let event = rx.try_recv().expect("the panic is turned into an event");
        let WorkerEvent::NonDefaultBranchCheckoutCompleted {
            target_branch,
            result,
            status_op_id,
            ..
        } = event
        else {
            panic!("expected a checkout completion");
        };
        assert_eq!(target_branch, "main");
        assert_eq!(status_op_id.as_deref(), Some("op-7"));
        let reason = result.expect_err("a panic is a failure");
        assert!(reason.contains("the switch blew up"), "{reason}");
        assert!(rx.try_recv().is_err(), "exactly one completion");
    }

    #[test]
    fn a_checkout_job_that_returns_adds_no_event_of_its_own() {
        let (tx, rx) = mpsc::channel();
        run_checkout_job_reporting_panics(
            checkout_action(),
            "main".to_string(),
            tx,
            None,
            |_, _, _, _| {},
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn resolve_start_dir_prefers_an_existing_configured_directory() {
        let dir = tempdir().expect("start tempdir");
        let mut config = Config::default();
        config.defaults.start_directory = Some(dir.path().to_string_lossy().to_string());
        assert_eq!(resolve_start_dir(&config), dir.path());
    }

    #[test]
    fn resolve_start_dir_expands_a_tilde_directory_under_home() {
        let home = home::home_dir().expect("a home directory");
        // A nested name is expanded under the home directory without being
        // created there: nothing is written inside the real home.
        assert_eq!(
            expand_home_prefix("~/a/start/dir"),
            home.join("a/start/dir")
        );
        // A bare `~` is the home directory itself.
        assert_eq!(expand_home_prefix("~"), home);
        let mut config = Config::default();
        // `~/..` is the home directory's parent, which exists, so it resolves
        // without anything being created inside the real home.
        config.defaults.start_directory = Some("~/..".to_string());
        assert_eq!(resolve_start_dir(&config), home.join(".."));
    }

    #[test]
    fn resolve_start_dir_falls_back_when_configured_path_is_missing() {
        let missing = tempdir().expect("missing tempdir");
        let missing_path = missing.path().join("does-not-exist");
        let mut config = Config::default();
        config.defaults.start_directory = Some(missing_path.to_string_lossy().to_string());
        // A non-existent configured path is skipped; the browser opens at $HOME,
        // or at the working directory when $HOME is unset.
        let expected = match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home),
            None => std::env::current_dir().expect("current dir"),
        };
        assert_eq!(resolve_start_dir(&config), expected);
    }

    /// The configured start folder is on a drive that stopped answering: the
    /// folder picker opens at home at once, on a thread that asks no folder
    /// anything, instead of waiting for the drive.
    #[test]
    fn a_start_directory_on_a_dead_drive_opens_the_picker_at_home_at_once() {
        let dir = tempdir().expect("start tempdir");
        let start = dir.path().join("far");
        std::fs::create_dir_all(&start).expect("start");
        let mut config = Config::default();
        config.defaults.start_directory = Some(start.to_string_lossy().to_string());
        let dead = crate::folder_wait::silence(&start);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _quiet = crate::folder_wait::ask_nothing();
            let _ = tx.send(resolve_start_dir(&config));
        });
        let opened = rx.recv_timeout(std::time::Duration::from_secs(5));
        drop(dead);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        assert_eq!(opened.ok(), home);
    }

    fn run_git(cwd: &Path, args: &[&str]) {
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

    #[test]
    fn browser_entries_flags_only_the_parent_row_as_parent() {
        // A tempdir with two child directories, one a git repo. The synthesized
        // "../" row must carry is_parent == true and keep its literal "../"
        // label; every real child directory must carry is_parent == false.
        let base = tempdir().expect("base tempdir");
        let plain = base.path().join("plain");
        let repo = base.path().join("repo");
        fs::create_dir(&plain).unwrap();
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main"]);

        let entries = browser_entries(base.path());

        let parent = entries
            .iter()
            .find(|e| e.is_parent)
            .expect("a parent row must be synthesized");
        assert_eq!(
            parent.label, "../",
            "the parent row keeps its literal label"
        );
        assert_eq!(
            entries.iter().filter(|e| e.is_parent).count(),
            1,
            "exactly one row is the parent"
        );

        let plain_entry = entries
            .iter()
            .find(|e| e.path == plain)
            .expect("the plain child must be listed");
        assert!(!plain_entry.is_parent, "a real child is not the parent");
        assert!(!plain_entry.is_git_repo);

        let repo_entry = entries
            .iter()
            .find(|e| e.path == repo)
            .expect("the git child must be listed");
        assert!(!repo_entry.is_parent, "a real child is not the parent");
        assert!(repo_entry.is_git_repo, "the git child is flagged a repo");
    }

    #[test]
    fn checkout_project_default_branch_inspection_uses_stored_leading_branch() {
        let repo = tempdir().expect("repo tempdir");
        run_git(repo.path(), &["init", "-b", "trunk"]);
        run_git(repo.path(), &["config", "user.name", "test"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "init"]);
        run_git(repo.path(), &["switch", "-c", "feature"]);

        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: repo.path().to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("codex"),
            leading_branch: Some("trunk".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "feature".to_string(),
            branch_status: ProjectBranchStatus::NotLeading,
            path_missing: false,
            created_at: None,
        };
        let (worker_tx, worker_rx) = mpsc::channel();

        run_checkout_project_default_branch_inspection_job(project, &worker_tx, None);

        match worker_rx.recv().expect("worker event") {
            WorkerEvent::CheckoutProjectDefaultBranchInspected { result, .. } => {
                let (current_branch, warning_kind) = result.expect("inspection");
                assert_eq!(current_branch, "feature");
                assert!(matches!(
                    warning_kind,
                    Some(BranchWarningKind::Known { default_branch }) if default_branch == "trunk"
                ));
            }
            _ => panic!("expected checkout inspection event"),
        }
    }

    /// A project added without the checkout records its feature branch as its
    /// base. "Check out the default branch" must still mean the REMOTE's
    /// default, not the stored base, or it would report the folder as already
    /// there and never move it.
    #[test]
    fn checkout_project_default_branch_inspection_prefers_the_remote_default_over_the_stored_base()
    {
        let repo = tempdir().expect("repo tempdir");
        run_git(repo.path(), &["init", "-b", "main"]);
        run_git(repo.path(), &["config", "user.name", "test"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        run_git(repo.path(), &["commit", "--allow-empty", "-m", "init"]);
        run_git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        run_git(
            repo.path(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        run_git(repo.path(), &["switch", "-c", "feature"]);

        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: repo.path().to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("codex"),
            leading_branch: Some("feature".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "feature".to_string(),
            branch_status: ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        };
        let (worker_tx, worker_rx) = mpsc::channel();

        run_checkout_project_default_branch_inspection_job(project, &worker_tx, None);

        match worker_rx.recv().expect("worker event") {
            WorkerEvent::CheckoutProjectDefaultBranchInspected { result, .. } => {
                let (current_branch, warning_kind) = result.expect("inspection");
                assert_eq!(current_branch, "feature");
                assert!(
                    matches!(
                        &warning_kind,
                        Some(BranchWarningKind::Known { default_branch }) if default_branch == "main"
                    ),
                    "expected a checkout of the remote default, got {warning_kind:?}"
                );
            }
            _ => panic!("expected checkout inspection event"),
        }
    }

    /// A worktree as git lists it: at `path`, with `head` out on `branch`.
    fn listed_worktree(path: &Path, head: &str, branch: &str) -> git::GitWorktree {
        git::GitWorktree {
            path: path.to_path_buf(),
            head: Some(head.to_string()),
            branch_name: Some(branch.to_string()),
            ..git::GitWorktree::default()
        }
    }

    /// A listing whose recorded worktrees, an agent's among them, lie on a folder that does not
    /// answer waits for them once, not once each, and reads no record that is gone: it answers
    /// within one bounded wait.
    #[test]
    fn a_listing_waits_once_for_recorded_folders_that_do_not_answer() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let far = root.join("far");
        fs::create_dir_all(&repo).unwrap();
        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: repo.to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::new("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        };
        let paths = DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("lock"),
            socket_path: root.join("dux.sock"),
        };
        for name in ["a", "b", "c", "gone"] {
            fs::create_dir_all(far.join(name)).unwrap();
            crate::test_git::record_dux_worktree(
                &paths.sessions_db_path,
                &project.id,
                &far.join(name),
                Some(name),
            );
        }
        let store = crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let gone = store
            .record_worktree(
                &crate::storage::NewWorktreeRecord {
                    project: crate::storage::RecordProject {
                        id: &project.id,
                        name: None,
                        path: None,
                    },
                    path: &far.join("gone").to_string_lossy(),
                    path_in_root: None,
                    branch: None,
                    branch_origin: None,
                },
                crate::storage::WorktreeOrigin::Created,
                crate::storage::WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .note_worktree_gone(gone, crate::storage::WorktreeStateReason::SeenMissing)
            .unwrap();
        let mut agent = crate::engine::test_support::sample_session("s1", &project.id, "d");
        if let Some(managed) = agent.workspace.as_managed_mut() {
            managed.worktree_path = far.join("d").to_string_lossy().into_owned();
        }
        let silenced = crate::folder_wait::silence(&far);

        let (tx, rx) = std::sync::mpsc::channel();
        let asked = std::time::Instant::now();
        std::thread::spawn(move || {
            let entries = classify_project_worktrees(
                &project,
                &paths,
                &[agent],
                &[],
                vec![listed_worktree(&repo, "0000000", "main")],
            );
            let _ = tx.send(entries.len());
        });
        let answered = rx
            .recv_timeout(crate::folder_wait::START_WAIT + std::time::Duration::from_millis(1500));
        let waited = asked.elapsed();
        let looked_at = |name: &str| crate::leftover_folders::identity_looked_at(&far.join(name));
        let (looked_at_a_record, looked_at_the_gone_one) = (looked_at("a"), looked_at("gone"));
        drop(silenced);

        assert_eq!(answered, Ok(1), "the listing waited {waited:?}");
        assert!(looked_at_a_record, "a record that is not gone is looked at");
        assert!(
            !looked_at_the_gone_one,
            "a record that is gone is not read from disk"
        );
    }

    #[test]
    fn classify_project_worktrees_marks_managed_external_and_existing_agent() {
        let root =
            std::env::temp_dir().join(format!("dux-classify-worktrees-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let managed = root.join("worktrees").join("demo").join("managed-orphan");
        let external = root.join("external checkout");
        let existing = root.join("worktrees").join("demo").join("existing-agent");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&managed).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::create_dir_all(&existing).unwrap();

        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: repo.to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::new("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        };
        let paths = DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("lock"),
            socket_path: root.join("dux.sock"),
        };
        crate::test_git::record_dux_worktree(
            &paths.sessions_db_path,
            &project.id,
            &managed,
            Some("managed-orphan"),
        );
        let sessions = vec![AgentSession {
            id: "session-1".to_string(),
            slot_tab_id: "session-1-slot".to_string(),
            provider: ProviderKind::new("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_focused_tab: None,
            workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
                project_id: project.id.clone(),
                project_path: Some(project.path.clone()),
                source_branch: "main".to_string(),
                branch_name: "existing".to_string(),
                initial_branch: "existing".to_string(),
                branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                worktree_path: existing.to_string_lossy().to_string(),
            }),
        }];
        let worktrees = vec![
            listed_worktree(&repo, "0000000", "main"),
            listed_worktree(&managed, "1111111", "managed-orphan"),
            listed_worktree(&external, "2222222", "feature"),
            listed_worktree(&existing, "3333333", "existing"),
        ];

        let entries = classify_project_worktrees(&project, &paths, &sessions, &[], worktrees);
        let managed_entry = entries
            .iter()
            .find(|entry| entry.path == managed.canonicalize().unwrap())
            .unwrap();
        assert!(!managed_entry.is_external());
        assert!(managed_entry.is_selectable());

        let external_entry = entries
            .iter()
            .find(|entry| entry.path == external.canonicalize().unwrap())
            .unwrap();
        assert!(external_entry.is_external());
        assert!(external_entry.is_selectable());

        let existing_entry = entries
            .iter()
            .find(|entry| entry.path == existing.canonicalize().unwrap())
            .unwrap();
        assert_eq!(existing_entry.existing_session_id(), Some("session-1"));
        assert!(!existing_entry.is_selectable());

        let project_checkout_entry = entries
            .iter()
            .find(|entry| entry.path == repo.canonicalize().unwrap())
            .unwrap();
        assert!(project_checkout_entry.is_project_checkout());
        assert!(!project_checkout_entry.is_selectable());

        let _ = fs::remove_dir_all(root);
    }

    /// A real repository for project `demo` and the paths of a dux whose
    /// worktree folder is `<root>/worktrees`.
    fn demo_repository(root: &Path) -> (Project, DuxPaths) {
        let repo = crate::engine::test_support::repo(root);
        let mut project = crate::engine::test_support::sample_project("p1", "");
        project.name = "demo".to_string();
        project.path = repo.to_string_lossy().into_owned();
        let paths = DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        (project, paths)
    }

    /// `git worktree add -b <branch> <path>` in the project's repository.
    fn add_worktree(project: &Project, branch: &str, path: &Path) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::engine::test_support::git(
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
        path.canonicalize().unwrap()
    }

    /// The listing's entry at `path`.
    fn entry_at(entries: &[ProjectWorktreeEntry], path: &Path) -> ProjectWorktreeEntry {
        entries
            .iter()
            .find(|entry| entry.path == path)
            .cloned()
            .unwrap_or_else(|| panic!("{} is listed: {entries:?}", path.display()))
    }

    /// A worktree dux made at `path` for project `demo`, recorded as its creates record one.
    fn add_duxs_worktree(
        project: &Project,
        paths: &DuxPaths,
        branch: &str,
        path: &Path,
    ) -> PathBuf {
        crate::test_git::add_dux_worktree(
            Path::new(&project.path),
            branch,
            path,
            &paths.sessions_db_path,
            &project.id,
        )
    }

    /// A worktree the person made inside one of dux's own worktrees lies under
    /// dux's folder, yet it is the person's own and not dux's to remove.
    #[test]
    fn a_worktree_nested_inside_a_dux_worktree_is_the_persons_own() {
        use crate::worker::WorktreeMaker as Maker;
        let scratch = crate::test_scratch::ScratchDir::new();
        let (project, paths) = demo_repository(scratch.path());
        let outer = add_duxs_worktree(
            &project,
            &paths,
            "agent-one",
            &paths.worktrees_root.join("demo").join("agent-one"),
        );
        let nested = add_worktree(&project, "mine", &outer.join(".worktrees").join("mine"));

        let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
        let entries = classify_project_worktrees(&project, &paths, &[], &[], worktrees);

        assert_eq!(entry_at(&entries, &outer).made_by, Maker::Dux);
        assert_eq!(entry_at(&entries, &nested).made_by, Maker::Person);
    }

    /// An agent of dux's in `worktree` on `branch`, as dux records it.
    fn dux_agent_in(id: &str, branch: &str, worktree: &Path) -> AgentSession {
        let mut agent = crate::engine::test_support::sample_session(id, "p1", branch);
        if let Some(managed) = agent.workspace.as_managed_mut() {
            managed.worktree_path = worktree.to_string_lossy().into_owned();
        }
        agent
    }

    /// An older dux named a worktree's folder after its branch, slashes kept, so
    /// one of its worktrees can lie inside another. It stays dux's while dux has
    /// a record of it, whether the agent is in memory or only in the session
    /// database; with no record dux cannot tell who made it, and says so.
    #[test]
    fn a_legacy_nested_dux_worktree_stays_duxs_by_its_record() {
        use crate::worker::{MakerDoubt, WorktreeMaker as Maker, WorktreeUnavailable as Why};
        let scratch = crate::test_scratch::ScratchDir::new();
        let (project, paths) = demo_repository(scratch.path());
        let outer = add_duxs_worktree(
            &project,
            &paths,
            "feat",
            &paths.worktrees_root.join("demo").join("feature"),
        );
        let legacy = add_worktree(&project, "feature/login", &outer.join("login"));
        let agent = dux_agent_in("s1", "feature/login", &legacy);
        let listing = |sessions: &[AgentSession]| {
            let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
            entry_at(
                &classify_project_worktrees(&project, &paths, sessions, &[], worktrees),
                &legacy,
            )
        };

        let unrecorded = listing(&[]);
        assert_eq!(unrecorded.made_by, Maker::Unknown(MakerDoubt::InDuxFolder));
        assert_eq!(
            unrecorded.unavailable(),
            Some(Why::MakerUnknown(MakerDoubt::InDuxFolder))
        );

        let in_memory = listing(std::slice::from_ref(&agent));
        assert_eq!(in_memory.made_by, Maker::Dux);
        assert!(matches!(in_memory.unavailable(), Some(Why::HeldByAgent(_))));

        crate::storage::SessionStore::open(&paths.sessions_db_path)
            .unwrap()
            .create_session(&agent)
            .unwrap();
        let in_database = listing(&[]);
        assert_eq!(in_database.made_by, Maker::Dux);
        assert_eq!(in_database.unavailable(), None);
    }

    /// A worktree dux made in its folder under another project name, such as a
    /// renamed project's, is dux's, and no agent of this project starts in it.
    #[test]
    fn a_dux_worktree_outside_the_projects_folder_stays_duxs() {
        use crate::worker::{WorktreeMaker as Maker, WorktreeUnavailable as Why};
        let scratch = crate::test_scratch::ScratchDir::new();
        let (project, paths) = demo_repository(scratch.path());
        let renamed = add_worktree(
            &project,
            "older",
            &paths.worktrees_root.join("old-name").join("older"),
        );
        crate::storage::SessionStore::open(&paths.sessions_db_path)
            .unwrap()
            .create_session(&dux_agent_in("s1", "older", &renamed))
            .unwrap();

        let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
        let entries = classify_project_worktrees(&project, &paths, &[], &[], worktrees);
        let entry = entry_at(&entries, &renamed);
        assert_eq!(entry.made_by, Maker::Dux);
        assert_eq!(entry.unavailable(), Some(Why::OutsideProjectFolder));
        let said = worktree_unavailable_prose(&Why::OutsideProjectFolder, &renamed, "demo").plain();
        assert!(!said.contains("did not make"), "{said}");
        assert!(!said.contains("Move it"), "{said}");
    }

    /// A worktree the person added by hand in dux's folder for the project, alone
    /// there as dux's own lie, has no record of dux making it: dux cannot tell
    /// who made it, and starts no agent in it.
    #[test]
    fn a_worktree_added_by_hand_in_the_projects_folder_is_of_unknown_maker() {
        use crate::worker::{MakerDoubt, WorktreeMaker as Maker, WorktreeUnavailable as Why};
        let scratch = crate::test_scratch::ScratchDir::new();
        let (project, paths) = demo_repository(scratch.path());
        let by_hand = add_worktree(
            &project,
            "by-hand",
            &paths.worktrees_root.join("demo").join("by-hand"),
        );

        let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
        let entries = classify_project_worktrees(&project, &paths, &[], &[], worktrees);
        let entry = entry_at(&entries, &by_hand);
        assert_eq!(entry.made_by, Maker::Unknown(MakerDoubt::InDuxFolder));
        assert_eq!(
            entry.unavailable(),
            Some(Why::MakerUnknown(MakerDoubt::InDuxFolder))
        );
    }

    /// A worktree whose agent was deleted keeping it stays dux's once the project
    /// is renamed and the worktree lies outside the project's folder: dux reads
    /// who made it from its record, not from where it lies.
    #[test]
    fn a_kept_worktree_stays_duxs_after_its_project_is_renamed() {
        use crate::worker::{WorktreeMaker as Maker, WorktreeUnavailable as Why};
        let scratch = crate::test_scratch::ScratchDir::new();
        let (mut project, paths) = demo_repository(scratch.path());
        let kept = add_worktree(
            &project,
            "kept",
            &paths.worktrees_root.join("demo").join("kept"),
        );
        let store = crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        store
            .create_session(&dux_agent_in("s1", "kept", &kept))
            .unwrap();
        store.delete_session("s1").unwrap();
        drop(store);
        project.name = "renamed".to_string();

        let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
        let entries = classify_project_worktrees(&project, &paths, &[], &[], worktrees);
        let entry = entry_at(&entries, &kept);
        assert_eq!(entry.made_by, Maker::Dux);
        assert_eq!(entry.unavailable(), Some(Why::OutsideProjectFolder));
    }

    /// A record whose path no longer names the worktree, as after dux's folder moved,
    /// still makes it dux's by its place under the worktrees folder.
    #[test]
    fn a_worktree_is_duxs_by_its_records_place_under_the_worktrees_folder() {
        use crate::worker::{MakerDoubt, WorktreeMaker as Maker};
        let scratch = crate::test_scratch::ScratchDir::new();
        let (project, paths) = demo_repository(scratch.path());
        let moved = add_worktree(
            &project,
            "moved",
            &paths.worktrees_root.join("demo").join("moved"),
        );
        let maker = || {
            let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
            entry_at(
                &classify_project_worktrees(&project, &paths, &[], &[], worktrees),
                &moved,
            )
            .made_by
        };
        assert_eq!(maker(), Maker::Unknown(MakerDoubt::InDuxFolder));

        crate::storage::SessionStore::open(&paths.sessions_db_path)
            .unwrap()
            .record_worktree(
                &crate::storage::NewWorktreeRecord {
                    project: crate::storage::RecordProject {
                        id: &project.id,
                        name: None,
                        path: None,
                    },
                    path: "/where/dux/kept/its/worktrees/demo/moved",
                    path_in_root: Some("demo/moved"),
                    branch: Some("moved"),
                    branch_origin: Some(crate::storage::WorktreeBranchOrigin::Created),
                },
                crate::storage::WorktreeOrigin::Created,
                crate::storage::WorktreeRecordedHow::AtCreate,
            )
            .unwrap();

        assert_eq!(maker(), Maker::Dux);
    }

    /// A worktree dux recorded with its folder's identity stops being dux's once the person
    /// removed it and put a worktree of their own at its path between two looks.
    #[test]
    fn a_worktree_put_in_place_of_duxs_between_two_looks_is_not_duxs() {
        use crate::worker::{MakerDoubt, WorktreeMaker as Maker};
        let scratch = crate::test_scratch::ScratchDir::new();
        let (project, paths) = demo_repository(scratch.path());
        let path = paths.worktrees_root.join("demo").join("swapped");
        let store = crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        let claim = store
            .claim_worktree_record(&crate::storage::NewWorktreeRecord {
                project: crate::storage::RecordProject {
                    id: &project.id,
                    name: None,
                    path: Some(&project.path),
                },
                path: path.to_str().unwrap(),
                path_in_root: None,
                branch: Some("dux-one"),
                branch_origin: Some(crate::storage::WorktreeBranchOrigin::Created),
            })
            .unwrap();
        let made = add_worktree(&project, "dux-one", &path);
        store
            .worktree_record_made(
                claim,
                made.to_str().unwrap(),
                crate::leftover_folders::folder_identity(&made).unwrap(),
                None,
            )
            .unwrap();
        let maker = || {
            let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
            entry_at(
                &classify_project_worktrees(&project, &paths, &[], &[], worktrees),
                &made,
            )
            .made_by
        };
        assert_eq!(maker(), Maker::Dux);

        crate::engine::test_support::git(
            Path::new(&project.path),
            &["worktree", "remove", "--force", made.to_str().unwrap()],
        );
        assert_eq!(add_worktree(&project, "mine", &path), made);

        assert_eq!(maker(), Maker::Unknown(MakerDoubt::MadeHereOnce));
    }

    /// A worktree dux recorded outside its worktrees folder, with its folder's identity, is one
    /// dux cannot tell who made, never the person's, while that folder cannot be read, and once
    /// the folder there is another one.
    #[test]
    fn a_recorded_worktree_whose_folder_is_unread_or_another_is_one_dux_cannot_tell() {
        use crate::worker::{MakerDoubt, WorktreeMaker as Maker};
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::test_scratch::ScratchDir::new();
        let root = scratch.path();
        let (project, paths) = demo_repository(root);
        let outside = root.join("elsewhere").join("kept");
        let kept = add_duxs_worktree(&project, &paths, "kept", &outside);
        let maker = || {
            let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
            entry_at(
                &classify_project_worktrees(&project, &paths, &[], &[], worktrees),
                &kept,
            )
            .made_by
        };
        assert_eq!(maker(), Maker::Dux);

        let parent = kept.parent().unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = maker();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(unreadable, Maker::Unknown(MakerDoubt::FolderUnread));

        crate::engine::test_support::git(
            Path::new(&project.path),
            &["worktree", "remove", "--force", kept.to_str().unwrap()],
        );
        assert_eq!(add_worktree(&project, "mine", &outside), kept);
        assert_eq!(maker(), Maker::Unknown(MakerDoubt::MadeHereOnce));
    }

    /// An agent whose worktree folder is gone, while git still registers it, is listed as
    /// holding it when the path the agent stores reaches the worktree through a link, so the
    /// manager offers no unregister of a worktree an agent holds.
    #[test]
    fn an_agent_whose_folder_is_gone_holds_its_worktree_reached_through_a_link() {
        let scratch = crate::test_scratch::ScratchDir::new();
        let root = scratch.path();
        let (project, paths) = demo_repository(root);
        let real = add_duxs_worktree(
            &project,
            &paths,
            "gone",
            &paths.worktrees_root.join("demo").join("gone"),
        );
        let link = root.join("through-a-link");
        std::os::unix::fs::symlink(real.parent().unwrap(), &link).unwrap();
        let mut agent = crate::engine::test_support::sample_session("s1", "p1", "gone");
        agent.workspace.as_managed_mut().unwrap().worktree_path =
            link.join("gone").to_string_lossy().into_owned();
        fs::remove_dir_all(&real).unwrap();

        let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
        let entries = classify_project_worktrees(&project, &paths, &[agent], &[], worktrees);

        let entry = entry_at(&entries, &real);
        assert!(entry.folder_gone, "{entry:?}");
        assert_eq!(
            entry
                .holder
                .as_ref()
                .map(|holder| holder.session_id.as_str()),
            Some("s1"),
            "{entry:?}"
        );
    }

    /// A worktree git records at a path that is now a link into dux's folder is
    /// not taken for dux's: dux cannot tell who made it.
    #[test]
    fn a_worktree_reached_through_a_link_into_duxs_folder_is_not_duxs() {
        use crate::worker::{MakerDoubt, WorktreeMaker as Maker, WorktreeUnavailable as Why};
        let scratch = crate::test_scratch::ScratchDir::new();
        let root = scratch.path();
        let (project, paths) = demo_repository(root);
        let mine = add_worktree(&project, "mine", &root.join("mine"));
        let moved = paths.worktrees_root.join("demo").join("mine");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::rename(&mine, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &mine).unwrap();

        let worktrees = git::list_worktrees(Path::new(&project.path)).unwrap();
        assert!(
            worktrees.iter().any(|worktree| worktree.path == mine),
            "git still records the link: {worktrees:?}"
        );
        let entries = classify_project_worktrees(&project, &paths, &[], &[], worktrees);
        let entry = entry_at(&entries, &moved.canonicalize().unwrap());
        assert_eq!(entry.made_by, Maker::Unknown(MakerDoubt::ThroughLink));
        assert_eq!(
            entry.unavailable(),
            Some(Why::MakerUnknown(MakerDoubt::ThroughLink))
        );
    }

    /// Each kind of worktree a project lists, made with real `git worktree add`,
    /// says who made it and why no agent may start in it.
    #[test]
    fn each_worktree_says_who_made_it_and_why_no_agent_may_start_in_it() {
        use crate::worker::{WorktreeMaker as Maker, WorktreeUnavailable as Why};
        let scratch = crate::test_scratch::ScratchDir::new();
        let root = scratch.path();
        let (project, paths) = demo_repository(root);
        let repo = PathBuf::from(&project.path).canonicalize().unwrap();
        let dux = crate::test_git::add_dux_worktree(
            &repo,
            "dux-one",
            &paths.worktrees_root.join("demo").join("dux-one"),
            &paths.sessions_db_path,
            "p1",
        );
        let mine = add_worktree(&project, "mine", &root.join("mine"));
        crate::engine::test_support::git(&repo, &["worktree", "lock", mine.to_str().unwrap()]);
        let stray = add_worktree(
            &project,
            "stray",
            &paths.worktrees_root.join("old-name").join("stray"),
        );
        let gone = add_worktree(&project, "gone", &root.join("gone"));
        fs::remove_dir_all(&gone).unwrap();
        let detached = add_worktree(&project, "loose", &root.join("loose"));
        crate::engine::test_support::git(&detached, &["checkout", "-q", "--detach"]);
        let held = add_worktree(&project, "held", &root.join("held"));
        let other = add_worktree(&project, "other", &root.join("other"));

        let mut agent = crate::engine::test_support::sample_session("s1", "p1", "held");
        agent.title = Some("busy-bee".to_string());
        agent.workspace = crate::model::AgentWorkspace::External(crate::model::ExternalWorkspace {
            project_id: "p1".to_string(),
            project_path: Some(project.path.clone()),
            source_branch: "main".to_string(),
            branch_name: "held".to_string(),
            initial_branch: "held".to_string(),
            worktree_path: held.to_string_lossy().into_owned(),
        });
        let mut other_project = crate::engine::test_support::sample_project("p2", "");
        other_project.name = "elsewhere".to_string();
        other_project.path = other.to_string_lossy().into_owned();

        let worktrees = git::list_worktrees(&repo).unwrap();
        let entries = classify_project_worktrees(
            &project,
            &paths,
            &[agent],
            &[project.clone(), other_project],
            worktrees,
        );
        let said = |path: &Path| {
            let entry = entry_at(&entries, path);
            (entry.made_by, entry.unavailable())
        };
        assert_eq!(said(&dux), (Maker::Dux, None));
        assert_eq!(said(&mine), (Maker::Person, None));
        assert!(entry_at(&entries, &mine).locked);
        assert_eq!(said(&repo), (Maker::Person, Some(Why::ProjectCheckout)));
        assert_eq!(
            said(&stray),
            (
                Maker::Unknown(crate::worker::MakerDoubt::InDuxFolder),
                Some(Why::MakerUnknown(crate::worker::MakerDoubt::InDuxFolder))
            )
        );
        assert_eq!(said(&gone), (Maker::Person, Some(Why::FolderGone)));
        assert_eq!(said(&detached), (Maker::Person, Some(Why::NoBranch)));
        assert_eq!(
            said(&held),
            (
                Maker::Person,
                Some(Why::HeldByAgent(crate::worker::WorktreeHolder {
                    session_id: "s1".to_string(),
                    name: "busy-bee".to_string(),
                }))
            )
        );
        assert_eq!(
            said(&other),
            (
                Maker::Person,
                Some(Why::OtherProjectCheckout {
                    name: "elsewhere".to_string()
                })
            )
        );

        // Added at a linked worktree, the project lists the main working tree
        // as one no agent may start in.
        let mut at_linked = project.clone();
        at_linked.path = mine.to_string_lossy().into_owned();
        let entries = classify_project_worktrees(
            &at_linked,
            &paths,
            &[],
            &[],
            git::list_worktrees(&repo).unwrap(),
        );
        assert_eq!(
            entry_at(&entries, &repo).unavailable(),
            Some(Why::MainWorkingTree)
        );
        assert_eq!(
            entry_at(&entries, &mine).unavailable(),
            Some(Why::ProjectCheckout)
        );
    }

    /// A bare repository's own entry is no working tree and is never listed;
    /// its linked worktrees are ordinary ones of the person's.
    #[test]
    fn a_bare_repositorys_own_entry_is_never_listed() {
        let scratch = crate::test_scratch::ScratchDir::new();
        let root = scratch.path();
        let (mut project, paths) = demo_repository(root);
        let bare = root.join("bare.git");
        crate::engine::test_support::git(
            root,
            &[
                "clone",
                "-q",
                "--bare",
                &project.path,
                bare.to_str().unwrap(),
            ],
        );
        project.path = bare.to_string_lossy().into_owned();
        let linked = add_worktree(&project, "linked", &root.join("linked"));

        let entries = classify_project_worktrees(
            &project,
            &paths,
            &[],
            &[],
            git::list_worktrees(&bare).unwrap(),
        );
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].path, linked);
        assert_eq!(entries[0].unavailable(), None);
    }

    /// THE WORKTREE-MANAGER GUARD. The manager can force-remove any directory
    /// under dux's managed area, and its "is an agent living here" check is this
    /// classification. A STANDALONE agent pointed at a managed worktree must
    /// therefore show up as occupied, or the manager would offer to delete the
    /// ground out from under it.
    ///
    /// Compared canonically, so a symlinked folder cannot hide the occupant.
    #[test]
    fn a_standalone_agent_occupying_a_managed_worktree_makes_it_unselectable() {
        let scratch = tempdir().unwrap();
        let root = scratch.path().to_path_buf();
        let repo = root.join("repo");
        let occupied = root.join("worktrees").join("demo").join("occupied");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&occupied).unwrap();
        let project = Project {
            id: "p1".to_string(),
            name: "demo".to_string(),
            path: repo.to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::new("claude"),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: crate::model::ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        };
        let paths = DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("lock"),
            socket_path: root.join("dux.sock"),
        };
        // Reached through a symlink, to prove the comparison is canonical.
        let link = root.join("link-to-occupied");
        std::os::unix::fs::symlink(&occupied, &link).unwrap();
        let sessions = vec![AgentSession {
            id: "sa1".to_string(),
            slot_tab_id: "sa1-slot".to_string(),
            provider: ProviderKind::new("claude"),
            title: Some("notes".to_string()),
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_focused_tab: None,
            workspace: crate::model::AgentWorkspace::Folder(crate::model::FolderWorkspace::chosen(
                link.to_string_lossy().to_string(),
            )),
        }];
        let worktrees = vec![git::GitWorktree {
            path: occupied.clone(),
            head: Some("1111111".to_string()),
            branch_name: Some("whatever".to_string()),
            ..git::GitWorktree::default()
        }];

        let entries = classify_project_worktrees(&project, &paths, &sessions, &[], worktrees);
        let entry = entries
            .iter()
            .find(|e| e.path == occupied.canonicalize().unwrap())
            .expect("the occupied worktree is listed");
        assert_eq!(
            entry.existing_session_id(),
            Some("sa1"),
            "a standalone agent occupies this directory and must be seen doing so"
        );
        assert!(
            !entry.is_selectable(),
            "the manager must not offer to remove a directory an agent is living in"
        );
    }

    #[test]
    fn load_projects_converts_project_config_to_project() {
        use crate::config::{Config, ProjectConfig};

        let cfg = ProjectConfig {
            id: "test-project-id".to_string(),
            path: "/nonexistent/path/that/does/not/exist".to_string(),
            name: Some("my-project".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
        };
        let config = Config::default();
        let mut created_ats = HashMap::new();
        let added = Utc::now();
        created_ats.insert("test-project-id".to_string(), added);
        let projects = load_projects(&[cfg], &created_ats, &config);

        assert_eq!(projects.len(), 1);
        let project = &projects[0];
        assert_eq!(project.id, "test-project-id");
        // created_at is threaded from the store row map keyed by project id.
        assert_eq!(project.created_at, Some(added));
        // No explicit provider → falls back to the global default ("claude").
        assert_eq!(
            project.default_provider.as_str(),
            config.defaults.provider.as_str()
        );
        // Missing path → branch_status is Unknown.
        assert!(matches!(
            project.branch_status,
            ProjectBranchStatus::Unknown
        ));
        // Missing path → path_missing is true.
        assert!(project.path_missing);
    }

    /// A repository whose HEAD names a ref git refuses must not load silently
    /// with a guessed leading branch: the folder and the reason reach the log,
    /// and the leading branch already stored for the project is kept.
    #[test]
    fn a_project_whose_branch_cannot_be_read_keeps_its_known_leading_branch_and_says_why() {
        use crate::config::{Config, ProjectConfig};

        let dir = tempdir().expect("branch tempdir");
        let repo = dir.path().join("broken");
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/bad name\n").unwrap();
        let cfg = ProjectConfig {
            id: "broken-project".to_string(),
            path: repo.to_string_lossy().to_string(),
            name: Some("broken".to_string()),
            default_provider: None,
            leading_branch: Some("trunk".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
        };
        let projects = load_projects(&[cfg], &HashMap::new(), &Config::default());
        let (_, logged) =
            crate::logger::capture_for_test(|| ProjectLook::of(&repo, LeadingBranch::Stored));
        assert_eq!(
            projects[0].leading_branch.as_deref(),
            Some("trunk"),
            "the leading branch dux already knew is kept"
        );
        let shown = repo.display().to_string();
        assert!(
            logged.iter().any(|line| line.contains("WARN")
                && line.contains(&shown)
                && line.contains("No such ref")),
            "the failure names the folder and the reason: {logged:#?}"
        );
    }

    #[test]
    fn leading_branch_for_project_returns_main_when_detached_and_no_remote_default() {
        // A non-git directory: remote_default_branch returns None, current
        // branch is None (detached). Must fall back to "main".
        let tmp = tempdir().unwrap();
        let result = leading_branch_for_project(tmp.path(), None);
        assert_eq!(result, "main");
    }

    #[test]
    fn leading_branch_for_project_returns_current_branch_when_no_remote_default() {
        // No remote default: should return whatever branch was passed.
        let tmp = tempdir().unwrap();
        let result = leading_branch_for_project(tmp.path(), Some("feature/my-thing"));
        assert_eq!(result, "feature/my-thing");
    }

    #[test]
    fn run_create_initial_commit_job_never_persists_an_empty_leading_branch() {
        // Born + detached HEAD (a double-race): create_initial_commit returns an
        // empty branch. The job must degrade leading_branch to the "main" fallback
        // rather than persist an empty string that would break agent creation.
        let repo = tempdir().unwrap();
        run_git(repo.path(), &["init", "-q", "-b", "main"]);
        run_git(repo.path(), &["config", "user.email", "t@t"]);
        run_git(repo.path(), &["config", "user.name", "test"]);
        run_git(
            repo.path(),
            &["commit", "-q", "--allow-empty", "-m", "init"],
        );
        run_git(repo.path(), &["checkout", "-q", "--detach"]);

        let (tx, rx) = mpsc::channel();
        run_create_initial_commit_job(
            crate::worker::InitialCommitAdd {
                path: repo.path().to_string_lossy().into_owned(),
                name: "x".to_string(),
                branch: "stale".to_string(),
                leading_branch: "stale".to_string(),
                initialized_repo: false,
                seeded_gitignore: false,
                seed_warning: None,
            },
            &tx,
            None,
        );
        match rx.recv().unwrap() {
            WorkerEvent::InitialCommitCreated { add, result, .. } => {
                assert!(result.is_ok(), "born repo is idempotent success");
                assert!(
                    !add.leading_branch.is_empty(),
                    "leading_branch must never be empty"
                );
                assert_eq!(add.leading_branch, "main");
                // current_branch is intentionally empty for a detached HEAD, the
                // codebase-standard "detached" representation (consumers guard it).
                assert_eq!(add.branch, "", "detached HEAD has no current branch");
            }
            _ => panic!("expected InitialCommitCreated event"),
        }
    }

    /// The test-side commit seam: set a LOCAL git identity in the
    /// just-initialized repo (clean CI has no global identity), then delegate
    /// to the production commit. No global or env git config is touched.
    fn commit_with_local_identity(path: &Path) -> anyhow::Result<String> {
        run_git(path, &["config", "user.name", "test"]);
        run_git(path, &["config", "user.email", "t@t"]);
        git::create_initial_commit(path)
    }

    fn init_add(path: &Path) -> crate::worker::InitialCommitAdd {
        crate::worker::InitialCommitAdd {
            path: path.to_string_lossy().into_owned(),
            name: "adopted".to_string(),
            branch: String::new(),
            leading_branch: String::new(),
            initialized_repo: false,
            seeded_gitignore: false,
            seed_warning: None,
        }
    }

    #[test]
    fn init_repo_and_commit_bootstraps_a_plain_folder() {
        // Happy path: plain folder becomes a repo with exactly one empty-tree
        // commit, the starter .gitignore is seeded, and the flags are set.
        let dir = tempdir().unwrap();
        fs::create_dir(dir.path().join("node_modules")).unwrap();

        let (add, result) = init_repo_and_commit(init_add(dir.path()), commit_with_local_identity);
        result.expect("bootstrap must succeed");
        assert!(add.initialized_repo, "initialized_repo must be set");
        assert!(add.seeded_gitignore, "seeded_gitignore must be set");
        assert!(add.seed_warning.is_none());
        assert!(!add.branch.is_empty(), "the committed branch is persisted");
        assert_ne!(add.leading_branch, "");
        assert!(dir.path().join(".gitignore").exists());
        let out = crate::git::test_support::git_command()
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1");
    }

    #[test]
    fn init_repo_and_commit_tolerates_a_raced_in_init() {
        // A folder that became an unborn repo between validation and the
        // worker (an init raced in) must not hard-fail: skip the init, still
        // seed and commit.
        let dir = tempdir().unwrap();
        run_git(dir.path(), &["init", "-q", "-b", "main"]);
        fs::create_dir(dir.path().join("node_modules")).unwrap();

        let (add, result) = init_repo_and_commit(init_add(dir.path()), commit_with_local_identity);
        result.expect("a raced-in init is benign");
        assert!(
            !add.initialized_repo,
            "the init was skipped, so the flag stays false"
        );
        assert!(add.seeded_gitignore, "the seed must still run");
        assert!(git::repo_has_commits(dir.path()), "the commit must land");
    }

    #[test]
    fn init_repo_and_commit_names_the_recovery_on_commit_failure() {
        // Catches the silent unborn-repo strand: a failed commit must tell the
        // user the folder is now a repository and how to recover.
        let dir = tempdir().unwrap();
        let (add, result) = init_repo_and_commit(init_add(dir.path()), |_| {
            anyhow::bail!("injected commit failure")
        });
        let err = result.expect_err("the injected failure must surface");
        assert!(
            err.contains("Initialized the repository at"),
            "error must name the initialized-repo state, got: {err}"
        );
        assert!(
            err.contains("re-add it and dux will offer to create the initial commit"),
            "error must name the recovery, got: {err}"
        );
        assert!(add.initialized_repo, "the init did land");
        assert!(git::is_git_repo(dir.path()), "no .git rollback on failure");
    }

    #[test]
    fn init_repo_and_commit_downgrades_a_seed_failure_to_a_warning() {
        // A .gitignore DIRECTORY makes the seed fail, but the job continues,
        // the commit lands, and seed_warning is populated: neither an abort nor
        // silent seed loss.
        let dir = tempdir().unwrap();
        fs::create_dir(dir.path().join("node_modules")).unwrap();
        fs::create_dir(dir.path().join(".gitignore")).unwrap();

        let (add, result) = init_repo_and_commit(init_add(dir.path()), commit_with_local_identity);
        result.expect("a seed failure must not abort the bootstrap");
        assert!(add.initialized_repo);
        assert!(!add.seeded_gitignore);
        let warning = add.seed_warning.expect("seed_warning must be populated");
        assert!(
            warning.contains("couldn't write its starter .gitignore"),
            "got: {warning}"
        );
        assert!(
            warning.contains("node_modules"),
            "the warning must name the unfiltered directories, got: {warning}"
        );
        assert!(git::repo_has_commits(dir.path()), "the commit must land");
    }
}
