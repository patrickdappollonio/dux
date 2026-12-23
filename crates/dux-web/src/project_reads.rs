//! REST reads scoped to a single project: worktree listing and removal, left-over
//! folder removal, worktree counts, and the add flow's path inspect and branch
//! listing. Response contracts are on each handler; the static route segments
//! coexist with `:id` because axum's matcher prefers a static segment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::{
    Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
};
use dux_core::answer::{Reason, Subject};
use dux_core::prose::Prose;
use serde::{Deserialize, Serialize};

use crate::answer::{self, Answer};
use crate::rest_common::{
    DuxJson, DuxPath as AxumPath, DuxQuery, id_within_bound, unknown_project,
};
use crate::server::AppState;

/// Upper bound on the `?path=` query value before any filesystem touch (matches
/// the bound used by the directory browser).
const MAX_PATH_LEN: usize = 4096;
/// The longest `run` the standing route takes; dux's own run names are far shorter.
const MAX_RUN_LEN: usize = 128;

/// The project read routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/projects/inspect", get(inspect_path))
        .route(
            "/api/v1/projects/worktree-counts",
            get(list_worktree_counts),
        )
        .route(
            "/api/v1/projects/{id}/worktrees",
            get(list_worktrees).delete(delete_worktree),
        )
        .route(
            "/api/v1/projects/{id}/leftover-folders/delete",
            axum::routing::post(delete_leftover_folder),
        )
        .route(
            "/api/v1/projects/{id}/worktrees/stop-programs",
            axum::routing::post(stop_programs_and_delete_worktree),
        )
        .route(
            "/api/v1/projects/{id}/worktrees/stop-programs/standing",
            get(stop_programs_question_standing),
        )
        .route(
            "/api/v1/projects/{id}/worktrees/keep",
            axum::routing::post(keep_worktree_with_programs),
        )
        .route("/api/v1/projects/{id}/branches", get(list_branches))
        .route(
            "/api/v1/projects/{id}/delete-worktrees",
            get(delete_worktrees_plan),
        )
        .route(
            "/api/v1/projects/{id}/new-agent-outlook",
            get(new_agent_outlook),
        )
}

// ── New agent outlook ──────────────────────────────────────────────────────────

/// What the create dialog says before a new agent is made in the project.
#[derive(Serialize)]
struct NewAgentOutlook {
    /// Shown while the copy box is ticked: the agent would start from the local
    /// leading branch, behind origin, so the checkout's uncommitted changes can be
    /// copied; `null` when that is not so. See
    /// [`dux_core::agent_job::copy_start_warning`].
    copy_changes_warning: Option<Prose>,
    /// How many files copying the project's uncommitted changes would carry, which the
    /// copy box names; `null` when it could not be counted.
    uncommitted_files: Option<u32>,
}

/// What the create dialog says of the checkout at `path`. `pulled_leading` is the
/// leading branch a create pulls before starting from, which the copy warning is
/// about; `None` when creates do not pull, so there is no warning. Blocking: it runs git.
fn read_new_agent_outlook(path: &Path, pulled_leading: Option<&str>) -> NewAgentOutlook {
    let uncommitted_files = dux_core::git::uncommitted_files_to_copy(path)
        .map_err(|error| {
            dux_core::logger::debug(&format!(
                "could not count the uncommitted files to copy in {}: {error:#}",
                path.display()
            ));
        })
        .ok();
    NewAgentOutlook {
        copy_changes_warning: pulled_leading
            .and_then(|leading| dux_core::agent_job::copy_start_warning(path, leading)),
        uncommitted_files,
    }
}

/// `GET /api/v1/projects/{id}/new-agent-outlook`: read from the project's checkout
/// and what dux last fetched, never from origin.
async fn new_agent_outlook(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    let spine = match state.engine.spine().await {
        Ok(spine) => spine,
        Err(unanswered) => return unanswered.into_response(),
    };
    let Some(project) = spine.projects.into_iter().find(|p| p.id == id) else {
        return unknown_project();
    };
    let pull_before_create = match state.engine.pull_before_create().await {
        Ok(pull) => pull,
        Err(unanswered) => return unanswered.into_response(),
    };
    if project.path_missing {
        return Json(NewAgentOutlook {
            copy_changes_warning: None,
            uncommitted_files: None,
        })
        .into_response();
    }
    let path = PathBuf::from(&project.path);
    let current = (!project.current_branch.is_empty()).then_some(project.current_branch);
    let leading = project.leading_branch;
    let outlook = tokio::task::spawn_blocking(move || {
        let leading = leading.unwrap_or_else(|| {
            dux_core::project_browser::leading_branch_for_project(&path, current.as_deref())
        });
        read_new_agent_outlook(&path, pull_before_create.then_some(leading.as_str()))
    })
    .await
    .unwrap_or_else(|error| {
        dux_core::logger::error(&format!(
            "the new-agent outlook for project {id} stopped: {error}"
        ));
        NewAgentOutlook {
            copy_changes_warning: None,
            uncommitted_files: None,
        }
    });
    Json(outlook).into_response()
}

// ── Branches ───────────────────────────────────────────────────────────────────

/// One branch the project's base could move to (a
/// [`dux_core::git::BranchChoice`] on the wire).
#[derive(Serialize)]
struct BranchChoiceView {
    name: String,
    /// `"local"`, or `"remote"` for a branch only origin has; choosing one of
    /// those creates the local branch, tracking it, before the switch.
    location: &'static str,
    /// The folder of another worktree that has the branch checked out, which git
    /// refuses to check out again; `null` for a free branch and the project's own.
    held_by: Option<String>,
}

#[derive(Serialize)]
struct BranchesReply {
    branches: Vec<BranchChoiceView>,
    /// Whether origin was fetched just now. `false` means the origin-only
    /// branches are as last fetched, and `fetch_error` says why.
    fetched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    fetch_error: Option<String>,
}

/// `GET /api/v1/projects/{id}/branches`: every branch the project folder could
/// switch to; `200` even on a failed fetch, `404` unknown project, `422` no folder,
/// and `500` when git cannot list.
async fn list_branches(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    let spine = match state.engine.spine().await {
        Ok(spine) => spine,
        Err(unanswered) => return unanswered.into_response(),
    };
    let Some(project) = spine.projects.into_iter().find(|p| p.id == id) else {
        return unknown_project();
    };
    let missing = || {
        Answer::prose(
            Reason::Refused,
            Prose::new()
                .text("Cannot list branches for ")
                .name(&project.name)
                .text(
                    " because its folder is missing. Restore the folder or remove the project, \
                     then try again.",
                ),
        )
        .into_response()
    };
    if project.path_missing {
        return missing();
    }
    let path = PathBuf::from(&project.path);
    let listing = tokio::task::spawn_blocking(move || {
        // The engine notices a vanished folder on its own schedule; answer here
        // without waiting, or git reports a missing folder as a failure to list.
        if !path.is_dir() {
            return None;
        }
        Some(dux_core::base_branch::load_branch_listing(
            &path,
            dux_core::base_branch::BASE_BRANCH_FETCH_TIMEOUT,
        ))
    })
    .await;
    match listing {
        Ok(None) => missing(),
        Ok(Some(Ok(listing))) => Json(BranchesReply {
            fetched: listing.fetched(),
            fetch_error: listing.fetch_error(),
            branches: listing
                .branches
                .into_iter()
                .map(|choice| BranchChoiceView {
                    name: choice.name,
                    location: match choice.location {
                        dux_core::git::BranchLocation::Local => "local",
                        dux_core::git::BranchLocation::Remote => "remote",
                    },
                    held_by: choice
                        .held_by
                        .map(|holder| holder.to_string_lossy().into_owned()),
                })
                .collect(),
        })
        .into_response(),
        Ok(Some(Err(error))) => {
            dux_core::logger::warn(&dux_core::format_whole!(
                "could not list branches for {}: {error}",
                project.name
            ));
            Answer::prose(
                Reason::Failed,
                Prose::new()
                    .text("Could not list the branches of ")
                    .name(&project.name)
                    .text(". Check the repository and try again; dux's log has the details."),
            )
            .into_response()
        }
        Err(error) => answer::task_failed("list branches", &error).into_response(),
    }
}

// ── Worktrees ──────────────────────────────────────────────────────────────────

/// What deleting a project with its worktrees does with each of its agents'
/// worktrees, as [`dux_core::project_prose::ProjectWorktrees`] says once git
/// was asked which hold another worktree.
#[derive(Serialize)]
struct DeleteWorktreesPlan {
    /// The worktrees dux made that the delete removes.
    removed: Vec<String>,
    /// The worktrees dux made that it keeps, as one the person made is inside.
    holding: Vec<String>,
    /// The worktrees dux made that it keeps, as another worktree is inside.
    holding_others: Vec<String>,
    /// The worktrees the person made that the project's agents run in.
    persons: Vec<String>,
    /// For each agent whose worktree goes and whose branches go with it, the
    /// commits only those branches hold.
    lost_commits: Vec<LostCommitsView>,
}

/// What a project delete loses in commits with one agent's branches, as
/// [`dux_core::branch_history::AgentLostCommits`] says it.
#[derive(Serialize)]
struct LostCommitsView {
    session_id: String,
    /// How many commits are on no branch that stays and no remote, `null` when
    /// git could not count them.
    count: Option<u32>,
    /// Whether the repository has anything to have pushed them to.
    has_remote_refs: Option<bool>,
    /// git's reason when it could not count, `null` when it could.
    error: Option<String>,
}

/// `GET /api/v1/projects/{id}/delete-worktrees`: which of the project's agents'
/// worktrees a delete with its worktrees removes and which it keeps, git asked
/// off the reactor, for the question asked before the delete.
async fn delete_worktrees_plan(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    let (inputs, branches) = match state.engine.project_delete_inputs(id).await {
        Err(unanswered) => return unanswered.into_response(),
        Ok(None) => return unknown_project(),
        Ok(Some(inputs)) => (inputs.worktrees, inputs.branches),
    };
    let planned = tokio::task::spawn_blocking(move || {
        let repo = Path::new(&inputs.project.path);
        dux_core::branch_history::project_delete_look(
            repo,
            dux_core::project_prose::ProjectWorktrees::of(&inputs.sessions, &inputs.project.id),
            &branches,
        )
    })
    .await;
    match planned {
        Ok((planned, lost)) => Json(DeleteWorktreesPlan {
            removed: planned.removed,
            holding: planned.holding,
            holding_others: planned.holding_others,
            persons: planned.persons,
            lost_commits: lost
                .into_iter()
                .map(|agent| {
                    let (count, has_remote_refs, error) = match agent.lost {
                        Ok(lost) => (Some(lost.count), Some(lost.has_remote_refs), None),
                        Err(reason) => (None, None, Some(reason)),
                    };
                    LostCommitsView {
                        session_id: agent.session_id,
                        count,
                        has_remote_refs,
                        error,
                    }
                })
                .collect(),
        })
        .into_response(),
        Err(error) => {
            answer::task_failed("ask git about the project's worktrees", &error).into_response()
        }
    }
}

/// A managed-worktree candidate, mirroring the frontend's
/// `ProjectWorktreeEntryView` (`projectsApi.ts` / `types.ts`).
#[derive(Serialize)]
struct ProjectWorktreeEntryView {
    worktree_path: String,
    branch_name: String,
    /// The real branch, `null` for a detached worktree; `branch_name` is a display
    /// label, so the delete dialog offers its branch checkbox only when this is set.
    branch: Option<String>,
    /// Who made it: `dux`, or `unknown` when dux cannot tell whether the person
    /// did. An `unknown` row is never adoptable, offers no branch delete, and is
    /// removed only with `maker_unknown=true` after a confirmation that says so.
    maker: &'static str,
    /// How many files are not committed, counted for an `unknown` row, whose
    /// confirmation says it; `null` when not counted.
    uncommitted_files: Option<u32>,
    /// git's reason when dux could not look for uncommitted files, which the
    /// confirmation of an `unknown` row names; `null` when it could.
    uncommitted_files_error: Option<String>,
    /// Why dux cannot tell who made an `unknown` row, which the row says;
    /// `null` for dux's.
    maker_doubt: Option<dux_core::worker::MakerDoubt>,
    adoptable: bool,
    /// Whether the manager offers to remove it: `offered`; `held` while an agent, something
    /// else or a removal under way keeps it; `elsewhere` when this project's manager does
    /// not remove it, which `note` says why.
    removal: &'static str,
    /// `gone` when its folder is gone, so removing it only unregisters it from git, else
    /// `here`.
    folder: &'static str,
    /// What the row says besides its branch and path, or `null`: why dux does not
    /// remove it here, or that its folder is gone and what removing it does.
    note: Option<Prose>,
    reason: Option<String>,
    /// Whether the worktree may hold uncommitted work: git said it does, or dux
    /// could not check. The delete confirmation warns on it, because removal is
    /// `--force` and there is no trash.
    dirty: bool,
    /// The agent holding this worktree; the client resolves its name from its own
    /// spine and points at that agent rather than offering another route to deletion.
    agent_id: Option<String>,
    /// A removal of this worktree has begun, so it is not adoptable or removable
    /// again; the client labels it "being removed".
    being_removed: bool,
    /// What else is using the worktree, as a sentence, or `null`; carried
    /// separately so a row its agent holds can say both.
    in_use: Option<String>,
}

/// A left-over folder row of the Worktrees manager: a worktree folder a
/// delete could not finish, which git no longer lists.
#[derive(Serialize)]
struct LeftoverFolderView {
    path: String,
    /// Whether the folder is still there; `false` when it was deleted by hand or
    /// replaced while a branch it kept remains, so the row is about that branch.
    folder_present: bool,
    /// The kept branches a delete can remove, by name.
    branches: Vec<String>,
    /// Where each of `branches` came from, in the same order.
    branch_origins: Vec<BranchOriginView>,
    /// The kept branches a delete would keep, each with why.
    undeletable: Vec<UndeletableBranchView>,
    /// The provenance the dialog warns by and defaults its box from (`created`,
    /// `attached`, `adopted`, `unknown`), or `null` when the manager kept the branches.
    branch_provenance: Option<&'static str>,
    /// What left the folder behind: `agent` or `manager`.
    left_by: &'static str,
    /// Whether the row offers a delete: a folder to delete, or a kept branch
    /// a delete can remove.
    offers_delete: bool,
    /// What is using the folder now, as dux-core's sentence for both
    /// surfaces, or `null`. A row with it offers no delete.
    in_use: Option<String>,
}

/// A branch a delete can remove and its own origin: `created`, `attached`,
/// `adopted`, `unknown`, or `null` when the worktree manager kept it.
#[derive(Serialize)]
struct BranchOriginView {
    name: String,
    provenance: Option<&'static str>,
}

/// A kept branch dux will not delete and why: `no_commit`, `checked_out` (with the
/// worktree's `path`), `moved` or `unchecked` (with git's `reason`).
#[derive(Serialize)]
struct UndeletableBranchView {
    name: String,
    why: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Serialize)]
struct WorktreesReply {
    entries: Vec<ProjectWorktreeEntryView>,
    leftovers: Vec<LeftoverFolderView>,
    /// The project's worktrees the person made, without its checkout, which
    /// an agent may be started in and dux never removes.
    persons: Vec<UnmanagedWorktreeView>,
    /// The project's worktrees dux cannot tell who made that the manager does
    /// not remove, without its checkout: no agent is started in them.
    unknown: Vec<UnmanagedWorktreeView>,
}

/// One of the project's worktrees the manager lists but never removes.
#[derive(Serialize)]
struct UnmanagedWorktreeView {
    worktree_path: String,
    /// The path with the home folder written `~`.
    worktree_label: String,
    /// The row's label: the branch, or a `detached <sha>` stand-in.
    branch_name: String,
    /// The real branch, `null` with no branch checked out.
    branch: Option<String>,
    /// The agent already working in it.
    agent_id: Option<String>,
    /// Why no agent may be started in it, `null` when one may.
    unavailable: Option<UnavailableView>,
    /// Why dux cannot tell who made it, `null` for one the person made.
    maker_doubt: Option<dux_core::worker::MakerDoubt>,
}

/// Why no agent may be started in a worktree, as
/// [`dux_core::worker::WorktreeUnavailable`] says: `kind` names the variant
/// in snake case, `name` is the other project or the agent it names, and
/// `doubt` why dux cannot tell who made it.
#[derive(Serialize)]
struct UnavailableView {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doubt: Option<dux_core::worker::MakerDoubt>,
}

impl UnavailableView {
    fn of(reason: dux_core::worker::WorktreeUnavailable) -> Self {
        use dux_core::worker::WorktreeUnavailable;
        let (kind, name, doubt) = match reason {
            WorktreeUnavailable::ProjectCheckout => ("project_checkout", None, None),
            WorktreeUnavailable::OtherProjectCheckout { name } => {
                ("other_project_checkout", Some(name), None)
            }
            WorktreeUnavailable::MainWorkingTree => ("main_working_tree", None, None),
            WorktreeUnavailable::HeldByAgent(holder) => ("held_by_agent", Some(holder.name), None),
            WorktreeUnavailable::OutsideProjectFolder => ("outside_project_folder", None, None),
            WorktreeUnavailable::MakerUnknown(doubt) => ("maker_unknown", None, Some(doubt)),
            WorktreeUnavailable::FolderGone => ("folder_gone", None, None),
            WorktreeUnavailable::NoBranch => ("no_branch", None, None),
        };
        Self { kind, name, doubt }
    }
}

/// The project's worktrees the manager lists but never removes, from the
/// classification the create route checks a worktree against: the person's,
/// then those dux cannot tell who made. Blocking: it runs git.
fn unmanaged_worktree_views(
    inputs: &crate::engine_actor::ProjectWorktreeInputs,
) -> Result<(Vec<UnmanagedWorktreeView>, Vec<UnmanagedWorktreeView>), String> {
    let (unknown, persons): (Vec<_>, Vec<_>) =
        dux_core::worktree_manager::list_unmanaged_worktrees(
            &inputs.project,
            &inputs.paths,
            &inputs.sessions,
            &inputs.projects,
        )
        .map_err(|error| dux_core::format_whole!("{error:#}"))?
        .into_iter()
        .map(|entry| UnmanagedWorktreeView {
            agent_id: entry.existing_session_id().map(str::to_string),
            unavailable: entry.unavailable().map(UnavailableView::of),
            maker_doubt: entry.maker_doubt(),
            worktree_label: dux_core::home_path::shorten_home(&entry.path),
            worktree_path: entry.path.to_string_lossy().into_owned(),
            branch_name: entry.branch_name,
            branch: entry.branch,
        })
        .partition(|view| view.maker_doubt.is_some());
    Ok((persons, unknown))
}

#[derive(Serialize)]
struct WorktreeCountsReply {
    /// project id → how many managed worktrees it has.
    counts: BTreeMap<String, usize>,
}

async fn list_worktrees(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    // Resolve the project and classification inputs from the engine, then classify
    // off-thread: classification shells to git, so it must not run on the reactor.
    match state.engine.project_worktree_inputs(id).await {
        Err(unanswered) => unanswered.into_response(),
        Ok(None) => unknown_project(),
        Ok(Some(inputs)) => {
            let project_name = inputs.project.name.clone();
            let ops = state.engine.worktree_ops().clone();
            let worker_tx = state.engine.worker_tx().clone();
            match tokio::task::spawn_blocking(move || {
                let entries = classify_managed_worktrees(&inputs, &ops)?;
                let (persons, unknown) = unmanaged_worktree_views(&inputs)?;
                let leftovers = leftover_folder_views(&inputs, &ops);
                // The answer is whole: the look at dux's records of these worktrees runs on
                // its own, and nothing here waits for it.
                dux_core::worktree_manager::look_at_records_later(
                    &inputs.paths.sessions_db_path,
                    &inputs.project,
                    &ops,
                    &worker_tx,
                );
                Ok::<_, String>((entries, leftovers, persons, unknown))
            })
            .await
            {
                Ok(Ok((entries, leftovers, persons, unknown))) => Json(WorktreesReply {
                    entries,
                    leftovers,
                    persons,
                    unknown,
                })
                .into_response(),
                Ok(Err(error)) => {
                    dux_core::logger::warn(&format!(
                        "could not list worktrees for {project_name}: {error}"
                    ));
                    Answer::prose(
                        Reason::Failed,
                        Prose::new()
                            .text("Could not list worktrees for ")
                            .name(&project_name)
                            .text(
                                ". Check the project folder and try again; dux's log has the \
                                 details.",
                            ),
                    )
                    .into_response()
                }
                Err(error) => answer::task_failed("list worktrees", &error).into_response(),
            }
        }
    }
}

/// Project a project's managed worktrees into wire-safe entries, using the core
/// listing shared with the TUI; only the wire names and reasons are decided here.
fn classify_managed_worktrees(
    inputs: &crate::engine_actor::ProjectWorktreeInputs,
    ops: &dux_core::worktree_ops::WorktreeOps,
) -> Result<Vec<ProjectWorktreeEntryView>, String> {
    let entries = dux_core::worktree_manager::list_manageable_worktrees_whole_error(
        &inputs.project,
        &inputs.paths,
        &inputs.sessions,
        &inputs.projects,
        ops,
        &inputs.busy,
    )?
    .into_iter()
    .map(|entry| ProjectWorktreeEntryView {
        adoptable: entry.is_adoptable(),
        removal: if entry.is_removable() {
            "offered"
        } else if entry.removed_here() {
            "held"
        } else {
            "elsewhere"
        },
        folder: if entry.dirty == dux_core::worktree_manager::DirtyState::NoFolder {
            "gone"
        } else {
            "here"
        },
        note: entry.note(),
        maker: match entry.maker {
            dux_core::worktree_manager::ManagerMaker::Dux => "dux",
            dux_core::worktree_manager::ManagerMaker::Unknown(_) => "unknown",
        },
        uncommitted_files: match entry.dirty {
            dux_core::worktree_manager::DirtyState::Dirty { files } => files,
            dux_core::worktree_manager::DirtyState::Clean => match entry.maker {
                dux_core::worktree_manager::ManagerMaker::Unknown(_) => Some(0),
                dux_core::worktree_manager::ManagerMaker::Dux => None,
            },
            dux_core::worktree_manager::DirtyState::Unchecked(_)
            | dux_core::worktree_manager::DirtyState::NoFolder => None,
        },
        uncommitted_files_error: match &entry.dirty {
            dux_core::worktree_manager::DirtyState::Unchecked(reason) => Some(reason.clone()),
            dux_core::worktree_manager::DirtyState::Clean
            | dux_core::worktree_manager::DirtyState::Dirty { .. }
            | dux_core::worktree_manager::DirtyState::NoFolder => None,
        },
        in_use: entry.busy.as_ref().map(|busy| format!("In use: {busy}.")),
        maker_doubt: entry.maker_doubt(),
        reason: if entry.being_removed {
            Some("Being removed: its agent was just deleted.".to_string())
        } else {
            match (&entry.attached_session_id, &entry.busy) {
                (Some(_), Some(busy)) => Some(format!("Already has an agent. In use: {busy}.")),
                (Some(_), None) => Some("Already has an agent.".to_string()),
                (None, Some(busy)) => Some(format!("In use: {busy}.")),
                (None, None) => None,
            }
        },
        being_removed: entry.being_removed,
        worktree_path: entry.path.to_string_lossy().to_string(),
        branch_name: entry.label,
        branch: entry.branch,
        dirty: entry.dirty.has_uncommitted_work(),
        agent_id: entry.attached_session_id,
    })
    .collect();
    Ok(entries)
}

/// The project's left-over folders, from the same core listing the terminal UI's
/// manager reads; runs in `spawn_blocking` because it reads the DB and shells to git.
fn leftover_folder_views(
    inputs: &crate::engine_actor::ProjectWorktreeInputs,
    ops: &dux_core::worktree_ops::WorktreeOps,
) -> Vec<LeftoverFolderView> {
    dux_core::leftover_folders::list_leftover_folders_with_origins(
        &inputs.project,
        &inputs.paths,
        ops,
        &inputs.busy,
    )
    .into_iter()
    .map(|listed| (listed.folder, listed.branch_origins))
    .map(|(folder, origins)| LeftoverFolderView {
        offers_delete: folder.offers_delete(),
        path: folder.path.to_string_lossy().into_owned(),
        folder_present: folder.folder_present,
        branch_origins: folder
            .branches
            .iter()
            .zip(origins)
            .map(|(name, provenance)| BranchOriginView {
                name: name.clone(),
                provenance: provenance.map(|p| p.as_str()),
            })
            .collect(),
        branches: folder.branches,
        undeletable: folder
            .undeletable
            .into_iter()
            .map(|branch| {
                use dux_core::leftover_folders::BranchBlock;
                let (why, path, reason) = match branch.why {
                    BranchBlock::NoCommit => ("no_commit", None, None),
                    BranchBlock::CheckedOut { path } => ("checked_out", Some(path), None),
                    BranchBlock::Moved => ("moved", None, None),
                    BranchBlock::Unchecked { reason } => ("unchecked", None, Some(reason)),
                };
                UndeletableBranchView {
                    name: branch.name,
                    why,
                    path,
                    reason,
                }
            })
            .collect(),
        branch_provenance: folder.provenance.map(|p| p.as_str()),
        left_by: match folder.left_by {
            dux_core::leftover_folders::LeftBy::Agent => "agent",
            dux_core::leftover_folders::LeftBy::Manager => "manager",
        },
        in_use: folder
            .busy
            .map(|busy| dux_core::leftover_folders::in_use_sentence(&busy)),
    })
    .collect()
}

// ── Worktree counts ────────────────────────────────────────────────────────────

/// How many managed worktrees each project has, so the picker labels rows before
/// the user drills in; one request, with all the git work in one `spawn_blocking`.
async fn list_worktree_counts(State(state): State<AppState>) -> Response {
    let spine = match state.engine.spine().await {
        Ok(spine) => spine,
        Err(unanswered) => return unanswered.into_response(),
    };
    let mut inputs = Vec::new();
    for project in spine.projects {
        match state
            .engine
            .project_worktree_inputs(project.id.clone())
            .await
        {
            Ok(Some(found)) => inputs.push((project.id, found)),
            Ok(None) => {}
            Err(unanswered) => return unanswered.into_response(),
        }
    }
    let ops = state.engine.worktree_ops().clone();
    match tokio::task::spawn_blocking(move || {
        let mut counts = BTreeMap::new();
        for (id, found) in inputs {
            let n = match classify_managed_worktrees(&found, &ops) {
                Ok(entries) => entries.len(),
                Err(error) => {
                    dux_core::logger::warn(&format!(
                        "could not count worktrees for project {id}: {error}"
                    ));
                    0
                }
            };
            counts.insert(id, n);
        }
        counts
    })
    .await
    {
        Ok(counts) => Json(WorktreeCountsReply { counts }).into_response(),
        Err(error) => answer::task_failed("count worktrees", &error).into_response(),
    }
}

// ── Delete one worktree ────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct DeleteWorktreeQuery {
    #[serde(default)]
    path: String,
    /// Also force-delete the branch the worktree is on; the default keeps it, and the
    /// manager's dialog defaults its checkbox on.
    #[serde(default)]
    delete_branch: bool,
    /// The person confirmed removing a worktree dux cannot tell it made, in a
    /// dialog that said so; such a worktree is refused without it, and its
    /// branch is always kept.
    #[serde(default)]
    maker_unknown: bool,
}

/// What the removal did to the worktree's branch; `None` means no deletion was
/// attempted, so the client must claim nothing either way.
#[derive(Serialize)]
struct BranchOutcomeReply {
    /// The branch the removal targeted.
    name: String,
    /// `deleted`, `already_gone` or `refused`.
    outcome: &'static str,
    /// git's own reason, on `refused` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl BranchOutcomeReply {
    fn from_core(name: String, deletion: &dux_core::git::BranchDeletion) -> Self {
        match deletion {
            dux_core::git::BranchDeletion::Deleted => Self {
                name,
                outcome: "deleted",
                reason: None,
            },
            dux_core::git::BranchDeletion::AlreadyGone => Self {
                name,
                outcome: "already_gone",
                reason: None,
            },
            dux_core::git::BranchDeletion::Refused { reason } => Self {
                name,
                outcome: "refused",
                reason: Some(dux_core::command_output::for_status(reason)),
            },
        }
    }
}

/// The 200 body of a successful removal.
#[derive(Serialize)]
struct DeleteWorktreeReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<BranchOutcomeReply>,
}

fn delete_worktree_response(
    requested_path: &str,
    result: Result<
        Result<
            dux_core::worktree_manager::RemovalOutcome,
            dux_core::worktree_manager::RemovalError,
        >,
        tokio::task::JoinError,
    >,
) -> Response {
    match result {
        Ok(Ok(outcome)) => worktree_outcome_response(requested_path, outcome),
        Ok(Err(error)) => worktree_error_response(requested_path, error),
        Err(error) => answer::task_failed("remove the worktree", &error).into_response(),
    }
}

fn worktree_outcome_response(
    requested_path: &str,
    outcome: dux_core::worktree_manager::RemovalOutcome,
) -> Response {
    use dux_core::worktree_manager::RemovalOutcome;
    if let Some(prose) = dux_core::worktree_manager::outcome_refusal_prose(requested_path, &outcome)
    {
        return match outcome {
            // 404: dux will not remove a directory it was not asked about, and an
            // external worktree or the source checkout is not the manager's to touch.
            RemovalOutcome::NotManaged => Answer::prose(Reason::Unknown, prose)
                .subject(Subject::Worktree)
                .into_response(),
            RemovalOutcome::Attached
            | RemovalOutcome::Busy { .. }
            | RemovalOutcome::BeingRemoved
            | RemovalOutcome::MakerUnknown
            | RemovalOutcome::NotHere(_) => Answer::prose(Reason::InTheWay, prose).into_response(),
            RemovalOutcome::Removed { .. } => {
                unreachable!("outcome_refusal_prose returns None for Removed")
            }
        };
    }
    match outcome {
        RemovalOutcome::Removed { path, branch } => {
            if let Some(branch_outcome) = &branch
                && matches!(
                    branch_outcome.deletion,
                    dux_core::git::BranchDeletion::Refused { .. }
                )
            {
                let report = dux_core::worktree_manager::removal_report(
                    &path.to_string_lossy(),
                    Some(branch_outcome),
                );
                let reply = BranchOutcomeReply::from_core(
                    branch_outcome.name.clone(),
                    &branch_outcome.deletion,
                );
                return Answer::status_text(Reason::Refused, report.message)
                    .done([dux_core::answer::DonePart::Worktree])
                    .field("delete_branch")
                    .data("branch", reply)
                    .into_response();
            }
            // 200 with a body rather than a bare 204: the client must be told what
            // happened to the branch, which it cannot infer from the checkbox it sent.
            Json(DeleteWorktreeReply {
                branch: branch
                    .map(|branch| BranchOutcomeReply::from_core(branch.name, &branch.deletion)),
            })
            .into_response()
        }
        _ => unreachable!("outcome_refusal_prose handles every non-Removed outcome"),
    }
}

fn worktree_error_response(
    requested_path: &str,
    error: dux_core::worktree_manager::RemovalError,
) -> Response {
    use dux_core::worktree_manager::RemovalError;
    match error {
        RemovalError::Mounted(prose) => Answer::prose(Reason::Refused, prose).into_response(),
        RemovalError::InTheWay(prose) => Answer::prose(Reason::InTheWay, prose).into_response(),
        // The question the browser opens its dialog for, its target in `ask`.
        RemovalError::Programs(question) => {
            let ask = question.ask().cloned();
            Answer::status_text(Reason::InTheWay, *question)
                .data("ask", ask)
                .into_response()
        }
        RemovalError::LeftoverFolder(leftover) => {
            dux_core::logger::warn(&format!(
                "worktree removal left folder behind at {requested_path}: {leftover} ({})",
                leftover.git_error
            ));
            Answer::prose(
                Reason::Failed,
                dux_core::worktree_manager::leftover_folder_prose(&leftover),
            )
            .done([dux_core::answer::DonePart::Registration])
            .into_response()
        }
        RemovalError::Failed(message) => {
            dux_core::logger::warn(&format!(
                "could not remove worktree {requested_path}: {message}"
            ));
            Answer::prose(
                Reason::Failed,
                Prose::new()
                    .text("Could not remove the worktree at ")
                    .name(requested_path)
                    .text(". Check the repository and try again; dux's log has the details."),
            )
            .into_response()
        }
    }
}

/// Refuse what the routes about a worktree's programs hold to one limit: a
/// folder that is empty and a run that is too long, as the standing route does.
fn refuse_bad_question_inputs(folder: &str, run: &str) -> Option<Response> {
    if folder.is_empty() {
        return Some(
            Answer::new(Reason::Invalid, "Specify the worktree folder.")
                .field("folder")
                .into_response(),
        );
    }
    if run.chars().count() > MAX_RUN_LEN {
        return Some(
            Answer::new(
                Reason::Invalid,
                format!(
                    "That run is longer than {MAX_RUN_LEN} characters. Check the run and try again."
                ),
            )
            .field("run")
            .into_response(),
        );
    }
    None
}

/// The answer "stop them and delete" to a worktree kept for the programs in it:
/// the target the question's `ask` named, without the project, which is the path's.
#[derive(Deserialize)]
struct StopProgramsBody {
    asked: dux_core::folder_programs::QuestionId,
    folder: String,
    delete_branch: bool,
    /// The delete was of a worktree dux cannot tell it made, asked after a
    /// confirmation that said so.
    #[serde(default)]
    maker_unknown: bool,
    programs: Vec<dux_core::folder_programs::NamedProgram>,
}

/// `POST /api/v1/projects/:id/worktrees/stop-programs`: stop exactly the named
/// programs, then delete the worktree as the manager does. `200` with the busy's
/// `key` once it is under way; how it ends rides the status stream under that key.
/// `409 attached` names who is in the way; `force_connected` goes ahead over them.
async fn stop_programs_and_delete_worktree(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    DuxQuery(force): DuxQuery<crate::rest_common::ForceConnectedQuery>,
    client: crate::server::SocketClient,
    headers: axum::http::HeaderMap,
    DuxJson(body): DuxJson<StopProgramsBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if let Some(refused) = refuse_bad_question_inputs(&body.folder, &body.asked.run) {
        return refused;
    }
    if body.folder.chars().count() > MAX_PATH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "That path is longer than {MAX_PATH_LEN} characters. Check the path and try again."
            ),
        )
        .field("folder")
        .into_response();
    }
    let command = dux_core::wire::WireCommand::StopProgramsAndDeleteWorktree {
        target: dux_core::folder_programs::StopProgramsTarget {
            asked: body.asked,
            project_id: id,
            folder: body.folder,
            delete_branch: body.delete_branch,
            maker_unknown: body.maker_unknown,
            programs: body.programs,
        },
    };
    match crate::rest_common::dispatch_guarded_unrecorded(
        &state, command, &headers, &force, &client,
    )
    .await
    {
        Ok(Ok(outcome)) => Json(serde_json::json!({
            "key": outcome.status.and_then(|status| status.key),
        }))
        .into_response(),
        Ok(Err(failure)) => crate::rest_common::refusal(failure),
        Err(refused) => refused.into_response(),
    }
}

#[derive(Deserialize)]
struct StandingQuery {
    folder: String,
    /// The run of dux that asked the question, as its `asked` names it.
    run: String,
    /// The question's place in that run's order, as its `asked` names it.
    turn: u64,
}

/// `GET /api/v1/projects/:id/worktrees/stop-programs/standing`: whether the
/// question named by `run` and `turn` about a worktree's programs still
/// stands, which a page that lost its connection asks when it is back.
/// `{ "standing": "stands" | "settled" | "unknown" }`: `settled` when a settle
/// after it was asked closed it, `unknown` when dux cannot tell (another run
/// asked it, or the settles since were forgotten).
async fn stop_programs_question_standing(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    DuxQuery(query): DuxQuery<StandingQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if query.folder.is_empty() {
        return Answer::new(Reason::Invalid, "Specify the worktree folder.")
            .field("folder")
            .into_response();
    }
    if query.run.chars().count() > MAX_RUN_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "That run is longer than {MAX_RUN_LEN} characters. Check the run and try again."
            ),
        )
        .field("run")
        .into_response();
    }
    if query.folder.chars().count() > MAX_PATH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "That path is longer than {MAX_PATH_LEN} characters. Check the path and try again."
            ),
        )
        .field("folder")
        .into_response();
    }
    match state.engine.project_path(id.clone()).await {
        Err(unanswered) => return unanswered.into_response(),
        Ok(None) => return unknown_project(),
        Ok(Some(_)) => {}
    }
    let asked = dux_core::folder_programs::QuestionId {
        run: query.run,
        turn: query.turn,
    };
    let standing = state
        .engine
        .settled_programs()
        .standing(&asked, &id, &query.folder);
    Json(serde_json::json!({ "standing": standing })).into_response()
}

#[derive(Deserialize)]
struct KeepWorktreeBody {
    /// The question being answered, as its `asked` names it.
    asked: dux_core::folder_programs::QuestionId,
    folder: String,
}

/// `POST /api/v1/projects/:id/worktrees/keep`: keep a worktree kept for the
/// programs in it, naming the question by `asked`. Nothing is stopped or
/// deleted; the status says so. A question settled since it was asked is
/// refused as `changed` and settles nothing.
async fn keep_worktree_with_programs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: axum::http::HeaderMap,
    DuxJson(body): DuxJson<KeepWorktreeBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if let Some(refused) = refuse_bad_question_inputs(&body.folder, &body.asked.run) {
        return refused;
    }
    if body.folder.chars().count() > MAX_PATH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "That path is longer than {MAX_PATH_LEN} characters. Check the path and try again."
            ),
        )
        .field("folder")
        .into_response();
    }
    match state
        .engine
        .apply_wire_scoped(
            dux_core::wire::WireCommand::KeepWorktreeWithPrograms {
                asked: body.asked,
                project_id: id,
                folder: body.folder,
            },
            crate::rest_common::scope_from_headers(&headers, &state.connections),
        )
        .await
    {
        Ok(_) => axum::http::StatusCode::OK.into_response(),
        Err(e) => crate::rest_common::refusal(e),
    }
}

async fn delete_worktree(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    DuxQuery(query): DuxQuery<DeleteWorktreeQuery>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if query.path.is_empty() {
        return Answer::new(Reason::Invalid, "Specify the worktree path to remove.")
            .field("path")
            .into_response();
    }
    if query.path.chars().count() > MAX_PATH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "That path is longer than {MAX_PATH_LEN} characters. Check the path and try again."
            ),
        )
        .field("path")
        .into_response();
    }
    let requested = PathBuf::from(&query.path);
    let asked = if query.maker_unknown {
        dux_core::worktree_manager::RemovalAsked::MakerUnknown
    } else if query.delete_branch {
        dux_core::worktree_manager::RemovalAsked::Duxs(
            dux_core::worktree_manager::BranchRemoval::Delete,
        )
    } else {
        dux_core::worktree_manager::RemovalAsked::Duxs(
            dux_core::worktree_manager::BranchRemoval::Keep,
        )
    };
    // Admitted against the engine's live state now, never the client's last listing,
    // and announced before the answer; the wait and the git work run off-thread.
    let result = match state
        .engine
        .admit_manager_removal(id, requested, asked)
        .await
    {
        Err(unanswered) => return unanswered.into_response(),
        Ok(None) => return unknown_project(),
        Ok(Some(dux_core::worktree_manager::RemovalAdmission::Refused(outcome))) => Ok(Ok(outcome)),
        Ok(Some(dux_core::worktree_manager::RemovalAdmission::Admitted(ticket))) => {
            tokio::task::spawn_blocking(move || ticket.run()).await
        }
    };
    delete_worktree_response(&query.path, result)
}

// ── Inspect ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct InspectQuery {
    #[serde(default)]
    path: String,
}

/// The branch-warning classification, mirroring the frontend's `BranchWarningView`
/// (`{ kind: "known", default_branch } | { kind: "heuristic" }`).
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum BranchWarningView {
    Known { default_branch: String },
    Heuristic,
}

#[derive(Serialize)]
struct InspectReply {
    /// How the path classifies for the add flow: `repo`, `bare`, `repo_subdir`
    /// (blocked) or `plain` (offer to initialize); a missing `kind` reads as `repo`.
    kind: &'static str,
    /// The enclosing repository root for `repo_subdir`; `None` inside git's internal
    /// directory (no user-facing root) and for every other kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_root: Option<String>,
    /// For the `plain` kind: names of starter-.gitignore candidate directories
    /// present in the folder, so the client can say what a seed would cover.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    gitignore_candidates: Vec<String>,
    current_branch: Option<String>,
    warning: Option<BranchWarningView>,
    /// `false` for an unborn HEAD, so the UI offers an initial commit; a transient git
    /// failure also yields `false`, and the add path re-checks fail-closed.
    has_commits: bool,
}

fn inspect_repo_blocking(repo: &Path) -> Result<InspectReply, String> {
    // Classify first so the add flow can tell a plain folder from a repo subfolder,
    // git-internal dir or repo root; indeterminate falls through to the probes.
    let kind = dux_core::git::repo_path_kind(repo);
    match kind {
        dux_core::git::RepoPathKind::NotARepo => {
            let gitignore_candidates = dux_core::gitignore_seed::matched_candidates(repo)
                .iter()
                .map(|c| c.dir.to_string())
                .collect();
            return Ok(InspectReply {
                kind: "plain",
                repo_root: None,
                gitignore_candidates,
                current_branch: None,
                warning: None,
                has_commits: false,
            });
        }
        dux_core::git::RepoPathKind::InsideWorkTree { root } => {
            return Ok(InspectReply {
                kind: "repo_subdir",
                repo_root: Some(root.to_string_lossy().to_string()),
                gitignore_candidates: Vec::new(),
                current_branch: None,
                warning: None,
                has_commits: true,
            });
        }
        dux_core::git::RepoPathKind::InsideGitDir { .. } => {
            // Same blocked treatment client-side; the panel copy degrades
            // to not naming a root.
            return Ok(InspectReply {
                kind: "repo_subdir",
                repo_root: None,
                gitignore_candidates: Vec::new(),
                current_branch: None,
                warning: None,
                has_commits: true,
            });
        }
        dux_core::git::RepoPathKind::BareRoot
        | dux_core::git::RepoPathKind::WorkTreeRoot
        | dux_core::git::RepoPathKind::Indeterminate => {}
    }
    let reply_kind = match kind {
        dux_core::git::RepoPathKind::BareRoot => "bare",
        _ => "repo",
    };
    let branch =
        dux_core::git::current_branch_opt(repo).map_err(|e| dux_core::format_whole!("{e:#}"))?;
    let has_commits = dux_core::git::repo_has_commits(repo);
    // Only the warning selection is the shared core decision; `kind` comes from
    // `RepoPathKind` and `has_commits` drives the initial-commit offer.
    let branch_warning = branch
        .as_deref()
        .and_then(|b| dux_core::git::branch_warning_kind(repo, b));
    let inspection = dux_core::add_project_plan::AddProjectInspection {
        path_kind: kind,
        current_branch: branch.clone(),
        branch_warning,
        has_commits,
    };
    let warning = match dux_core::add_project_plan::add_project_plan(&inspection).warning {
        dux_core::add_project_plan::AddProjectWarning::NotOnDefaultBranch { default_branch } => {
            Some(BranchWarningView::Known { default_branch })
        }
        dux_core::add_project_plan::AddProjectWarning::NotOnDefaultBranchUnknown => {
            Some(BranchWarningView::Heuristic)
        }
        dux_core::add_project_plan::AddProjectWarning::None => None,
    };
    Ok(InspectReply {
        kind: reply_kind,
        repo_root: None,
        gitignore_candidates: Vec::new(),
        current_branch: branch,
        warning,
        has_commits,
    })
}

async fn inspect_path(
    State(_state): State<AppState>,
    DuxQuery(query): DuxQuery<InspectQuery>,
) -> Response {
    let path = query.path;
    // The path is inspected straight off the filesystem (it is not a registered
    // project yet), so it must be an absolute path.
    if path.is_empty() {
        return Answer::new(
            Reason::Invalid,
            "Choose a folder path to inspect before continuing.",
        )
        .field("path")
        .into_response();
    }
    if !Path::new(&path).is_absolute() {
        return Answer::prose(
            Reason::Invalid,
            Prose::new()
                .text("The path ")
                .name(&path)
                .text(" is relative; enter an absolute path starting from the root folder."),
        )
        .field("path")
        .into_response();
    }
    if path.chars().count() > MAX_PATH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!("That path is longer than {MAX_PATH_LEN} characters. Choose a shorter path."),
        )
        .field("path")
        .into_response();
    }

    let path_for_error = path.clone();
    // Bounded git plumbing reads with no working-tree writes, off the reactor; a
    // detached HEAD yields a null branch and no warning.
    let result = tokio::task::spawn_blocking(move || inspect_repo_blocking(Path::new(&path))).await;

    match result {
        Ok(Ok(reply)) => Json(reply).into_response(),
        Ok(Err(error)) => {
            dux_core::logger::warn(&format!("could not inspect {path_for_error}: {error}"));
            Answer::prose(
                Reason::Failed,
                Prose::new()
                    .text("Could not inspect ")
                    .name(&path_for_error)
                    .text(". Check the repository and try again; dux's log has the details."),
            )
            .into_response()
        }
        Err(error) => answer::task_failed("inspect the folder", &error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    /// The browser's toast for a refused branch delete shows git's reason cut
    /// like every other status.
    #[test]
    fn a_refused_branch_delete_s_reason_is_cut_for_the_toast() {
        let limit = dux_core::command_output::STATUS_OUTPUT_CHARS;
        let reason = format!("cannot delete branch {}", "b".repeat(limit * 2));

        let reply = BranchOutcomeReply::from_core(
            "feature".to_string(),
            &dux_core::git::BranchDeletion::Refused { reason },
        );

        let shown = reply.reason.expect("a refusal carries its reason");
        assert!(
            shown.ends_with("(the full output is in dux.log)"),
            "{shown}"
        );
        assert!(shown.chars().count() < limit + 100, "{shown}");
    }

    use crate::test_support::router_no_auth;

    /// Initialize a git repo on `main` with one commit so `current_branch`
    /// resolves and there is no `origin/HEAD` (the heuristic-warning path).
    fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let ok = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("README.md"), "hi").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
    }

    /// The create dialog's copy box counts the checkout's uncommitted files, and
    /// says nothing of a count for a clean one.
    #[test]
    fn the_new_agent_outlook_counts_the_checkout_s_uncommitted_files() {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let clean = read_new_agent_outlook(repo.path(), None);
        assert_eq!(
            serde_json::to_value(&clean).unwrap()["uncommitted_files"],
            0
        );

        std::fs::write(repo.path().join("README.md"), "changed").unwrap();
        std::fs::write(repo.path().join("new.txt"), "new").unwrap();
        let dirty = read_new_agent_outlook(repo.path(), None);
        assert_eq!(
            serde_json::to_value(&dirty).unwrap(),
            serde_json::json!({"copy_changes_warning": null, "uncommitted_files": 2})
        );
    }

    /// The delete question names each agent whose branch goes with its
    /// worktree and how many commits only that branch holds.
    #[tokio::test]
    async fn the_delete_question_counts_the_commits_each_agent_s_branch_loses() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let worktree = tmp.path().join("w-feat");
        let git = |dir: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                worktree.to_str().unwrap(),
            ],
        );
        for message in ["one", "two"] {
            git(&worktree, &["commit", "-q", "--allow-empty", "-m", message]);
        }
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.projects.push(dux_core::model::Project {
            id: "p1".to_string(),
            name: "alpha".to_string(),
            path: repo.to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: dux_core::model::ProviderKind::new("claude"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
            current_branch: "main".to_string(),
            branch_status: dux_core::model::ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        });
        let mut agent = crate::test_support::sample_agent("s1");
        if let Some(managed) = agent.workspace.as_managed_mut() {
            managed.worktree_path = worktree.to_string_lossy().into_owned();
        }
        engine.sessions.push(agent);
        let app = crate::server::router(crate::test_support::spawn_test_engine(engine, &tmp));

        let (status, _, body) = get_answer(app, "/api/v1/projects/p1/delete-worktrees").await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["lost_commits"],
            serde_json::json!([{
                "session_id": "s1",
                "count": 2,
                "has_remote_refs": false,
                "error": null,
            }])
        );
    }

    #[tokio::test]
    async fn inspect_reports_current_branch() {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/projects/inspect?path={path}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["current_branch"], "main");
        // On `main` with no origin, there is no warning.
        assert!(value["warning"].is_null());
    }

    async fn get_answer(
        app: axum::Router,
        uri: &str,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            panic!(
                "expected JSON answer from {uri} (status {status}), got {:?}: {err}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, headers, body)
    }

    fn header_str<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|v| v.to_str().ok())
    }

    #[tokio::test]
    async fn inspect_rejects_empty_path_with_400() {
        let (_tmp, app) = router_no_auth();
        let (status, headers, body) = get_answer(app, "/api/v1/projects/inspect?path=").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header_str(&headers, dux_core::client::stated::FIELD_HEADER),
            Some("path")
        );
        assert_eq!(body["error"], "invalid");
        assert!(body["message"].as_str().is_some_and(|m| m.ends_with('.')));
    }

    #[tokio::test]
    async fn inspect_rejects_relative_path_with_400() {
        let (_tmp, app) = router_no_auth();
        let (status, headers, body) =
            get_answer(app, "/api/v1/projects/inspect?path=relative/dir").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header_str(&headers, dux_core::client::stated::FIELD_HEADER),
            Some("path")
        );
        assert_eq!(body["error"], "invalid");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "relative/dir")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn inspect_rejects_too_long_path_and_answers_git_failure_with_500_failed() {
        let (_tmp, app) = router_no_auth();
        let long_path = format!("/{}", "a".repeat(MAX_PATH_LEN + 1));
        let (status, headers, body) = get_answer(
            app.clone(),
            &format!("/api/v1/projects/inspect?path={long_path}"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header_str(&headers, dux_core::client::stated::FIELD_HEADER),
            Some("path")
        );
        assert_eq!(body["error"], "invalid");

        // A valid git dir whose HEAD names an invalid ref passes `rev-parse --git-dir`
        // and fails `symbolic-ref --quiet --short HEAD` with exit 128.
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        std::fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/a..b\n").unwrap();
        let repo_path = repo.path().to_string_lossy().to_string();
        let (status, headers, body) =
            get_answer(app, &format!("/api/v1/projects/inspect?path={repo_path}")).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("failed")
        );
        assert_eq!(body["error"], "failed");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
            "{body}"
        );
        assert!(
            !message.contains("fatal:") && !message.contains("symbolic-ref"),
            "raw git error must stay in dux's log: {body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == repo_path)),
            "{body}"
        );
    }

    /// Build a detached-HEAD repo: init on `main`, commit once, then detach.
    fn init_repo_detached(dir: &Path) {
        let run = |args: &[&str]| {
            let ok = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("README.md"), "hi").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
        // Detach HEAD at the current commit.
        run(&["checkout", "--detach"]);
    }

    #[tokio::test]
    async fn inspect_detached_head_reports_null_branch_200() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_detached(repo.path());
        let path = repo.path().to_string_lossy().to_string();

        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/projects/inspect?path={path}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        // Detached HEAD: branch must be JSON null and no warning emitted.
        assert!(
            value["current_branch"].is_null(),
            "expected null current_branch, got {value}"
        );
        assert!(
            value["warning"].is_null(),
            "expected null warning, got {value}"
        );
    }

    /// Init a repo with `git init` but NO commit (unborn HEAD).
    fn init_repo_no_commit(dir: &Path) {
        let run = |args: &[&str]| {
            let ok = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "Test"]);
    }

    #[tokio::test]
    async fn inspect_reports_has_commits_true_for_repo_with_commit() {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/projects/inspect?path={path}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["has_commits"], true, "got {value}");
    }

    #[tokio::test]
    async fn inspect_reports_no_commits_for_unborn_repo() {
        let repo = tempfile::tempdir().unwrap();
        init_repo_no_commit(repo.path());
        let path = repo.path().to_string_lossy().to_string();
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/projects/inspect?path={path}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // An unborn repo is still a valid git repo, so inspect succeeds (200)
        // and simply reports has_commits: false so the UI can offer to create
        // the initial commit.
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["has_commits"], false, "got {value}");
    }

    async fn inspect_json(path: &str) -> (StatusCode, serde_json::Value) {
        let (_tmp, app) = router_no_auth();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/projects/inspect?path={path}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn inspect_classifies_a_plain_folder_with_candidates() {
        // Was a 400; the adopt-a-folder flow now classifies a non-repo as
        // `kind: "plain"` and names the starter-.gitignore candidates so the
        // client can offer to initialize it.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("node_modules")).unwrap();
        let (status, value) = inspect_json(&dir.path().to_string_lossy()).await;
        assert_eq!(status, StatusCode::OK, "got {value}");
        assert_eq!(value["kind"], "plain");
        assert_eq!(value["has_commits"], false);
        let candidates: Vec<&str> = value["gitignore_candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(candidates, vec!["node_modules"]);
    }

    #[tokio::test]
    async fn inspect_classifies_repo_subdirs_and_git_dirs_as_blocked() {
        // Catches the client offering add (or init) on a folder inside a repo:
        // the server is the authority over the picker's `.git`-existence label.
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let sub = repo.path().join("src");
        std::fs::create_dir(&sub).unwrap();

        let (status, value) = inspect_json(&sub.to_string_lossy()).await;
        assert_eq!(status, StatusCode::OK, "got {value}");
        assert_eq!(value["kind"], "repo_subdir");
        assert_eq!(
            value["repo_root"].as_str().unwrap(),
            repo.path().canonicalize().unwrap().to_string_lossy()
        );

        let git_dir = repo.path().join(".git");
        let (status, value) = inspect_json(&git_dir.to_string_lossy()).await;
        assert_eq!(status, StatusCode::OK, "got {value}");
        assert_eq!(value["kind"], "repo_subdir");
        assert!(
            value.get("repo_root").is_none() || value["repo_root"].is_null(),
            "a git-internal dir names no user-facing root, got {value}"
        );
    }

    #[tokio::test]
    async fn inspect_classifies_a_bare_root_with_branch_fields() {
        // Catches the client offering `git init` on a bare repository.
        let bare = tempfile::tempdir().unwrap();
        let ok = dux_core::test_git::fixture_git()
            .args(["init", "--bare", "-b", "main"])
            .current_dir(bare.path())
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok);
        let (status, value) = inspect_json(&bare.path().to_string_lossy()).await;
        assert_eq!(status, StatusCode::OK, "got {value}");
        assert_eq!(value["kind"], "bare");
        // The existing probes still run for a bare repo.
        assert_eq!(value["current_branch"], "main");
        assert_eq!(value["has_commits"], false);
    }

    #[tokio::test]
    async fn inspect_work_tree_root_reports_kind_repo() {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let (status, value) = inspect_json(&repo.path().to_string_lossy()).await;
        assert_eq!(status, StatusCode::OK, "got {value}");
        assert_eq!(value["kind"], "repo");
        assert_eq!(value["current_branch"], "main");
    }

    #[tokio::test]
    async fn worktrees_404_for_unknown_project() {
        let (_tmp, app) = router_no_auth();
        let (status, headers, body) = get_answer(app, "/api/v1/projects/nope/worktrees").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header_str(&headers, dux_core::answer::SUBJECT_HEADER),
            Some("project")
        );
        assert_eq!(body["error"], "unknown");
    }

    fn app_with_project(
        scratch: &dux_core::test_scratch::ScratchDir,
        state_root: &Path,
        project_id: &str,
        project_name: &str,
        project_path: &Path,
    ) -> axum::Router {
        let mut engine = crate::test_support::unstarted_test_engine(state_root);
        engine.projects.push(dux_core::model::Project {
            id: project_id.to_string(),
            name: project_name.to_string(),
            path: project_path.to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: dux_core::model::ProviderKind::new("claude"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
            current_branch: "main".to_string(),
            branch_status: dux_core::model::ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        });
        let handle = crate::test_support::spawn_test_engine(engine, scratch);
        crate::server::router(handle)
    }

    #[tokio::test]
    async fn worktrees_listing_failure_answers_500_failed_with_project_chip() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let not_a_repo = tmp.path().join("plain");
        std::fs::create_dir_all(&not_a_repo).unwrap();
        let app = app_with_project(&tmp, &tmp.path().join("state"), "p1", "alpha", &not_a_repo);

        let (status, headers, body) = get_answer(app, "/api/v1/projects/p1/worktrees").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("failed")
        );
        assert_eq!(body["error"], "failed");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
            "{body}"
        );
        assert!(
            !message.contains("fatal:") && !message.contains("not a git repository"),
            "raw git error must stay in dux's log: {body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "alpha")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn branches_answers_unknown_refused_missing_folder_and_failed_git() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let missing = tmp.path().join("gone");
        let app = app_with_project(&tmp, &tmp.path().join("state1"), "p1", "alpha", &missing);

        let (status, headers, body) =
            get_answer(app.clone(), "/api/v1/projects/nope/branches").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header_str(&headers, dux_core::answer::SUBJECT_HEADER),
            Some("project")
        );
        assert_eq!(body["error"], "unknown");

        let (status, headers, body) = get_answer(app, "/api/v1/projects/p1/branches").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("refused")
        );
        assert_eq!(body["error"], "refused");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
            "{body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "alpha")),
            "{body}"
        );

        let not_a_repo = tmp.path().join("plain");
        std::fs::create_dir_all(&not_a_repo).unwrap();
        let app2 = app_with_project(&tmp, &tmp.path().join("state2"), "p2", "beta", &not_a_repo);
        let (status, headers, body) = get_answer(app2, "/api/v1/projects/p2/branches").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("failed")
        );
        assert_eq!(body["error"], "failed");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
            "{body}"
        );
        assert!(
            !message.contains("fatal:") && !message.contains("not a git repository"),
            "raw git error must stay in dux's log: {body}"
        );
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == "beta")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn leftover_delete_route_validates_body_and_unknown_project() {
        let (_tmp, app) = router_no_auth();

        let post = |router: axum::Router, uri: &'static str, body: &'static str| async move {
            let resp = router
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            (status, headers, json)
        };

        let (status, headers, body) = post(
            app.clone(),
            "/api/v1/projects/p1/leftover-folders/delete",
            "{not json",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(body["error"], "invalid");

        let (status, headers, body) = post(
            app.clone(),
            "/api/v1/projects/p1/leftover-folders/delete",
            r#"{"path":"/tmp/missing"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("unknown")
        );
        assert_eq!(
            header_str(&headers, dux_core::answer::SUBJECT_HEADER),
            Some("project")
        );
        assert_eq!(body["error"], "unknown");

        let tmp = dux_core::test_scratch::ScratchDir::new();
        let dir = tmp.path().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let app2 = app_with_project(&tmp, &tmp.path().join("state"), "p1", "alpha", &dir);
        let (status, headers, body) = post(
            app2,
            "/api/v1/projects/p1/leftover-folders/delete",
            r#"{"path":""}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            header_str(&headers, dux_core::answer::REASON_HEADER),
            Some("invalid")
        );
        assert_eq!(
            header_str(&headers, dux_core::client::stated::FIELD_HEADER),
            Some("path")
        );
        assert_eq!(body["error"], "invalid");
    }

    struct LeftoverCase {
        outcome: dux_core::leftover_folders::LeftoverRemovalOutcome,
        status: StatusCode,
        reason: Option<&'static str>,
        subject: Option<&'static str>,
        done: Option<&'static str>,
    }

    async fn assert_leftover_cases(cases: Vec<LeftoverCase>) {
        for case in cases {
            let label = format!("{:?}", case.outcome);
            let resp = leftover_outcome_response("/tmp/wt/foo", case.outcome);
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(status, case.status, "{label}: {body}");
            assert_eq!(
                header_str(&headers, dux_core::answer::REASON_HEADER),
                case.reason,
                "{label}: {body}"
            );
            assert_eq!(
                header_str(&headers, dux_core::answer::SUBJECT_HEADER),
                case.subject,
                "{label}: {body}"
            );
            assert_eq!(
                header_str(&headers, dux_core::client::stated::DONE_HEADER),
                case.done,
                "{label}: {body}"
            );
            if let Some(reason) = case.reason {
                assert_eq!(body["error"], reason, "{label}: {body}");
                assert!(body["segments"].is_array(), "{label}: {body}");
                let message = body["message"].as_str().unwrap();
                assert!(
                    message.ends_with('.'),
                    "sentence must end with a full stop: {label}: {body}"
                );
                if case.done == Some("folder") && case.status != StatusCode::INTERNAL_SERVER_ERROR
                    || (case.status == StatusCode::INTERNAL_SERVER_ERROR
                        && header_str(&headers, dux_core::client::stated::FIELD_HEADER)
                            == Some("delete_branches"))
                {
                    assert!(body["branch"].is_array(), "{label}: {body}");
                    assert!(body.get("branches").is_none(), "{label}: {body}");
                }
            } else {
                assert!(
                    body["warning"].as_bool() == Some(false),
                    "200 leftover reply must have warning:false: {label}: {body}"
                );
            }
        }
    }

    impl LeftoverCase {
        fn new(
            outcome: dux_core::leftover_folders::LeftoverRemovalOutcome,
            status: StatusCode,
            reason: Option<&'static str>,
            subject: Option<&'static str>,
            done: Option<&'static str>,
        ) -> Self {
            Self {
                outcome,
                status,
                reason,
                subject,
                done,
            }
        }
    }

    /// A worktree kept because another filesystem is mounted inside it, and a
    /// left-over folder kept for the same reason, answer the browser as
    /// refused: nothing was deleted, and no amount of waiting removes the
    /// mount, so the reason cannot be "in the way".
    #[tokio::test]
    async fn a_mounted_removal_answers_refused() {
        let prose = || {
            Prose::new()
                .text("The worktree at ")
                .name("/tmp/wt/foo")
                .text(" was not removed: another filesystem is mounted inside it at ")
                .name("/tmp/wt/foo/sub")
                .text(". Unmount it and try again.")
        };
        let cases = [
            worktree_error_response(
                "/tmp/wt/foo",
                dux_core::worktree_manager::RemovalError::Mounted(prose()),
            ),
            leftover_outcome_response(
                "/tmp/wt/foo",
                dux_core::leftover_folders::LeftoverRemovalOutcome::Mounted { prose: prose() },
            ),
        ];
        for resp in cases {
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(
                header_str(&headers, dux_core::answer::REASON_HEADER),
                Some("refused"),
                "{body}"
            );
            assert_eq!(body["error"], "refused", "{body}");
        }
    }

    #[tokio::test]
    async fn leftover_outcome_response_maps_declined_busy_and_failed_outcomes() {
        use dux_core::leftover_folders::LeftoverRemovalOutcome as O;
        let sub = PathBuf::from("/tmp/wt/foo/sub");
        let denied = "permission denied".to_string();
        let err = |o, status, reason| LeftoverCase::new(o, status, Some(reason), None, None);
        let cases = vec![
            LeftoverCase::new(
                O::NotManaged,
                StatusCode::NOT_FOUND,
                Some("unknown"),
                Some("folder"),
                None,
            ),
            LeftoverCase::new(
                O::NotLeftover,
                StatusCode::NOT_FOUND,
                Some("unknown"),
                Some("folder"),
                None,
            ),
            err(
                O::HoldsProjectCheckout,
                StatusCode::UNPROCESSABLE_ENTITY,
                "refused",
            ),
            err(O::Symlink, StatusCode::UNPROCESSABLE_ENTITY, "refused"),
            err(O::Registered, StatusCode::UNPROCESSABLE_ENTITY, "refused"),
            err(
                O::HoldsCheckout { path: sub.clone() },
                StatusCode::UNPROCESSABLE_ENTITY,
                "refused",
            ),
            err(O::BeingRemoved, StatusCode::CONFLICT, "in-the-way"),
            err(
                O::Busy {
                    reason: dux_core::engine::KeptReason::NeedsInstruction(
                        "a terminal is open".into(),
                    ),
                },
                StatusCode::CONFLICT,
                "in-the-way",
            ),
            err(
                O::Unreadable {
                    reason: denied.clone(),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed",
            ),
            err(
                O::GitUnknown {
                    reason: "git failed".into(),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed",
            ),
            err(
                O::Unlookable {
                    path: sub,
                    reason: denied.clone(),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed",
            ),
            LeftoverCase::new(
                O::StillThere {
                    leftovers: vec!["lock".into()],
                    more: 2,
                    error: denied,
                },
                StatusCode::INTERNAL_SERVER_ERROR,
                Some("failed"),
                None,
                Some("folder-partly"),
            ),
        ];
        assert_leftover_cases(cases).await;
    }

    #[tokio::test]
    async fn leftover_outcome_response_maps_removed_and_already_gone_branch_outcomes() {
        use dux_core::leftover_folders::{
            BranchFate, LeftoverBranchOutcome, LeftoverRemovalOutcome as O,
        };
        let br = |fate| {
            vec![LeftoverBranchOutcome {
                name: "feat".into(),
                fate,
            }]
        };
        let ok = |o| LeftoverCase::new(o, StatusCode::OK, None, None, None);
        let refused = |o| {
            LeftoverCase::new(
                o,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("refused"),
                None,
                Some("folder"),
            )
        };
        let failed = |o| {
            LeftoverCase::new(
                o,
                StatusCode::INTERNAL_SERVER_ERROR,
                Some("failed"),
                None,
                Some("folder"),
            )
        };
        let refused_fate = || BranchFate::Refused {
            reason: "checked out".into(),
        };
        let failed_fate = || BranchFate::CheckFailed {
            reason: "git broke".into(),
        };
        let cases = vec![
            ok(O::Removed {
                branches: br(BranchFate::Deleted),
            }),
            refused(O::Removed {
                branches: br(refused_fate()),
            }),
            refused(O::Removed {
                branches: br(BranchFate::Moved),
            }),
            refused(O::Removed {
                branches: br(BranchFate::Unverifiable),
            }),
            failed(O::Removed {
                branches: br(failed_fate()),
            }),
            ok(O::FolderAlreadyGone { branches: vec![] }),
            ok(O::FolderAlreadyGone {
                branches: br(BranchFate::Deleted),
            }),
            ok(O::FolderAlreadyGone {
                branches: br(BranchFate::AlreadyGone),
            }),
            refused(O::FolderAlreadyGone {
                branches: br(refused_fate()),
            }),
            refused(O::FolderAlreadyGone {
                branches: br(BranchFate::Moved),
            }),
            failed(O::FolderAlreadyGone {
                branches: br(failed_fate()),
            }),
        ];
        assert_leftover_cases(cases).await;
    }
}

// ── Delete one left-over folder ────────────────────────────────────────────────

#[derive(Deserialize)]
struct DeleteLeftoverFolderBody {
    #[serde(default)]
    path: String,
    /// The kept branches to delete with the folder, by name. Empty (the
    /// default) deletes none; a name the folder did not keep is ignored.
    #[serde(default)]
    delete_branches: Vec<String>,
}

/// What a Delete folder request came to: whether the folder went, whether the
/// sentence is a warning, and the sentence with its name parts.
#[derive(Serialize)]
struct DeleteLeftoverFolderReply {
    removed: bool,
    warning: bool,
    message: String,
    segments: Option<Vec<dux_core::prose::ProseSegment>>,
}

#[derive(Serialize)]
struct LeftoverBranchOutcomeView {
    name: String,
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

fn leftover_branch_views(
    branches: &[dux_core::leftover_folders::LeftoverBranchOutcome],
) -> Vec<LeftoverBranchOutcomeView> {
    use dux_core::leftover_folders::BranchFate;
    branches
        .iter()
        .map(|branch| {
            let (outcome, reason) = match &branch.fate {
                BranchFate::Deleted => ("deleted", None),
                BranchFate::Kept => ("kept", None),
                BranchFate::AlreadyGone => ("already_gone", None),
                BranchFate::Moved => ("moved", None),
                BranchFate::Refused { reason } => ("refused", Some(reason.clone())),
                BranchFate::CheckFailed { reason } => ("check_failed", Some(reason.clone())),
                BranchFate::Unverifiable => ("unverifiable", None),
            };
            LeftoverBranchOutcomeView {
                name: branch.name.clone(),
                outcome,
                reason,
            }
        })
        .collect()
}

fn classify_leftover_branches(
    branches: &[dux_core::leftover_folders::LeftoverBranchOutcome],
) -> Option<Reason> {
    use dux_core::leftover_folders::BranchFate;
    if branches
        .iter()
        .any(|b| matches!(b.fate, BranchFate::CheckFailed { .. }))
    {
        return Some(Reason::Failed);
    }
    if branches.iter().any(|b| {
        matches!(
            b.fate,
            BranchFate::Refused { .. } | BranchFate::Moved | BranchFate::Unverifiable
        )
    }) {
        return Some(Reason::Refused);
    }
    None
}

fn leftover_outcome_response(
    path: &str,
    outcome: dux_core::leftover_folders::LeftoverRemovalOutcome,
) -> Response {
    use dux_core::leftover_folders::LeftoverRemovalOutcome;
    let report = dux_core::leftover_folders::leftover_removal_report(path, &outcome);
    match outcome {
        LeftoverRemovalOutcome::NotManaged | LeftoverRemovalOutcome::NotLeftover => {
            Answer::status_text(Reason::Unknown, report.message)
                .subject(Subject::Folder)
                .into_response()
        }
        LeftoverRemovalOutcome::HoldsProjectCheckout
        | LeftoverRemovalOutcome::Symlink
        | LeftoverRemovalOutcome::Registered
        | LeftoverRemovalOutcome::Mounted { .. }
        | LeftoverRemovalOutcome::NoAnswer { .. }
        | LeftoverRemovalOutcome::HoldsCheckout { .. } => {
            Answer::status_text(Reason::Refused, report.message).into_response()
        }
        LeftoverRemovalOutcome::BeingRemoved | LeftoverRemovalOutcome::Busy { .. } => {
            Answer::status_text(Reason::InTheWay, report.message).into_response()
        }
        LeftoverRemovalOutcome::Unreadable { .. }
        | LeftoverRemovalOutcome::GitUnknown { .. }
        | LeftoverRemovalOutcome::Unlookable { .. } => {
            Answer::status_text(Reason::Failed, report.message).into_response()
        }
        LeftoverRemovalOutcome::StillThere {
            leftovers, more, ..
        } => Answer::status_text(Reason::Failed, report.message)
            .done([dux_core::answer::DonePart::FolderPartly])
            .data("leftovers", leftovers)
            .data("more", more)
            .into_response(),
        LeftoverRemovalOutcome::Removed { ref branches }
        | LeftoverRemovalOutcome::FolderAlreadyGone { ref branches } => {
            if let Some(reason) = classify_leftover_branches(branches) {
                return Answer::status_text(reason, report.message)
                    .done([dux_core::answer::DonePart::Folder])
                    .field("delete_branches")
                    .data("branch", leftover_branch_views(branches))
                    .into_response();
            }
            let (message, segments) = report.message.into_parts();
            Json(DeleteLeftoverFolderReply {
                removed: matches!(outcome, LeftoverRemovalOutcome::Removed { .. }),
                warning: report.warning,
                message,
                segments,
            })
            .into_response()
        }
    }
}

async fn delete_leftover_folder(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    DuxJson(body): DuxJson<DeleteLeftoverFolderBody>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_project();
    }
    if body.path.is_empty() {
        return Answer::new(
            Reason::Invalid,
            "Specify the left-over folder path to delete.",
        )
        .field("path")
        .into_response();
    }
    if body.path.chars().count() > MAX_PATH_LEN {
        return Answer::new(
            Reason::Invalid,
            format!(
                "That path is longer than {MAX_PATH_LEN} characters. Check the path and try again."
            ),
        )
        .field("path")
        .into_response();
    }
    let requested = PathBuf::from(&body.path);
    // Admitted against the engine's live state, then checked and deleted off-thread;
    // both halves are core's, shared with the terminal UI's worktree manager.
    let result = match state
        .engine
        .admit_leftover_removal(id, requested, body.delete_branches)
        .await
    {
        Err(unanswered) => return unanswered.into_response(),
        Ok(None) => return unknown_project(),
        Ok(Some(dux_core::leftover_folders::LeftoverAdmission::Refused(outcome))) => {
            Ok(Ok(outcome))
        }
        Ok(Some(dux_core::leftover_folders::LeftoverAdmission::Admitted(ticket))) => {
            tokio::task::spawn_blocking(move || ticket.run()).await
        }
    };
    match result {
        Ok(Ok(outcome)) => leftover_outcome_response(&body.path, outcome),
        Ok(Err(error)) => {
            dux_core::logger::warn(&format!(
                "could not delete left-over folder {}: {error}",
                body.path
            ));
            Answer::prose(
                Reason::Failed,
                Prose::new()
                    .text("Could not delete the left-over folder at ")
                    .name(&body.path)
                    .text(". Try again; dux's log has the details."),
            )
            .into_response()
        }
        Err(error) => answer::task_failed("delete the left-over folder", &error).into_response(),
    }
}
