//! The engine's half of removal coordination: the per-worktree registry of
//! operations in flight ([`crate::worktree_ops`]), the removals announced on it,
//! and the project-delete cascade that routes every agent through the same
//! deferred, worker-run removal a single delete takes.
//!
//! The seam into process lifecycle is deliberately one call: a cascade begins
//! each agent's delete through [`Engine::begin_delete_session`], which stops the
//! agent's processes and parks the worktree removal until they have exited
//! (`reap_terminating_ptys` hands it to
//! [`Engine::dispatch_deferred_worktree_removal`]). Nothing here waits for a
//! process itself.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use crate::engine::{
    BeginDeleteSessionOutcome, Engine, EventReaction, Final, HandlerStatusOp, InFlightKey,
    StatusUpdate,
};
use crate::status_text::StatusText;
use crate::worker::WorkerEvent;
use crate::worktree_ops::{HoldOwner, HoldRefused, RemovalClaim, WorktreeOpKind, WorktreeOps};

/// Everything the engine keeps about removals in flight. One field on the
/// engine so its constructors do not each have to know the parts.
#[derive(Default)]
pub struct RemovalCoordination {
    /// The registry itself, shared by handle with workers and the web routes.
    pub ops: WorktreeOps,
    /// The questions about programs in a worktree that were settled lately.
    pub settled_programs: crate::folder_programs::SettledLedger,
    /// A worktree-removing delete announces its removal at once, keyed by session
    /// id, so the folder is "being removed" through the whole grace period.
    pub(crate) claims: HashMap<String, RemovalClaim>,
    /// Project deletions in progress, by project id.
    pub(crate) project_deletions: HashMap<String, ProjectDeletion>,
    /// Session id to the project whose cascade is waiting on its removal.
    pub(crate) cascade_members: HashMap<String, String>,
    /// Agents being created, by create op id, and the project each is for.
    pub(crate) creating: HashMap<String, Option<String>>,
    /// The record of the branches each create in a project may delete when it
    /// fails, by create op id, until the create has ended.
    pub(crate) creates_may_delete: HashMap<String, crate::worktree_ops::BranchDeleteTicket>,
    /// The agent's label by session id, kept while its removal runs so a
    /// waiting status can name an agent whose record is already gone.
    pub(crate) labels: HashMap<String, String>,
    /// Deletes waiting for the look for a mount in their worktree, by session id.
    pub(crate) mount_checks: HashMap<String, crate::engine::mount_check::PendingAgentDelete>,
    /// The key of each delete's final by session id, until its removal starts or ends.
    pub(crate) final_keys: HashMap<String, String>,
    /// Each running worktree removal, by session id.
    pub(crate) running_in_project: HashMap<String, RunningRemoval>,
}

/// A running worktree removal.
#[derive(Debug)]
pub(crate) struct RunningRemoval {
    /// Its project, so a removal that ends after its project went says what
    /// is true then.
    pub(crate) project_id: String,
    /// The branches it may delete, which a delete of any project of the same
    /// repository counts as going.
    pub(crate) leaving: crate::branch_history::Leaving,
}

impl RemovalCoordination {
    /// Note that the removal of agent `session_id`'s worktree is running in
    /// the checkout at `project_path`, with what it does with the agent's
    /// branches.
    pub(crate) fn note_running(
        &mut self,
        session_id: &str,
        project_path: &str,
        managed: &crate::model::ManagedWorkspace,
        branches: &crate::branch_history::BranchPlan,
    ) {
        self.running_in_project.insert(
            session_id.to_string(),
            RunningRemoval {
                project_id: managed.project_id.clone(),
                leaving: crate::branch_history::Leaving::of_plan(project_path, branches),
            },
        );
    }
}

impl std::fmt::Debug for RemovalCoordination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemovalCoordination")
            .field("ops", &self.ops)
            .field("claims", &self.claims)
            .field("cascade_members", &self.cascade_members)
            .field("creating", &self.creating)
            .field("labels", &self.labels)
            .finish_non_exhaustive()
    }
}

/// What a startup-command rerun holds while it runs: the agent's one run, and
/// its hold on the worktree. Both are released when this drops.
pub struct StartupRerunClaim {
    /// The agent's one startup-command run.
    pub run: crate::process_sessions::StartupRunGuard,
    /// The hold on the worktree.
    pub hold: crate::worktree_ops::WorktreeOpGuard,
}

impl std::fmt::Debug for StartupRerunClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupRerunClaim")
            .field("hold", &self.hold)
            .finish_non_exhaustive()
    }
}

/// What a project deletion reports when its last worktree removal lands.
#[derive(Debug)]
pub struct ProjectDeletionOutcome {
    pub(crate) project_name: String,
    /// Why the deletion did not go ahead, when a worktree is refused for a mount.
    pub(crate) refused: Option<crate::prose::Prose>,
    pub(crate) agents: usize,
    /// How many worktrees were removed.
    pub(crate) removed: usize,
    /// Each worktree that could not be removed, and why.
    pub failures: Vec<(String, crate::engine::KeptReason)>,
    /// Each worktree dux made that was kept, home-shortened, because one the
    /// person made is inside it, and the sentence saying so.
    pub(crate) kept_holding: Vec<(String, crate::engine::KeptReason)>,
    /// Each worktree the person made that an agent of the project ran in:
    /// kept, as dux never removes one.
    pub(crate) kept_own: Vec<String>,
    /// What could not be saved, and why, when something could not: the
    /// session database or config.toml.
    pub(crate) persist_failure: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeletionPhase {
    /// Waiting, bounded, for an agent being created in the project to finish.
    AwaitingCreate,
    /// Looking for a mount in the agents' worktrees, before anything is ended.
    CheckingMounts,
    /// The records are gone and the worktree removals are running.
    Removing,
}

pub(crate) struct ProjectDeletion {
    project_name: String,
    was_real: bool,
    phase: DeletionPhase,
    op: Option<HandlerStatusOp<ProjectDeletionOutcome>>,
    pending: HashSet<String>,
    /// Worktree path by session id, so a failure can name the folder.
    paths: HashMap<String, String>,
    agents: usize,
    removed: usize,
    failures: Vec<(String, crate::engine::KeptReason)>,
    kept_holding: Vec<(String, crate::engine::KeptReason)>,
    kept_own: Vec<String>,
    persist_failure: Option<(String, String)>,
}

/// Why `folder`, a worktree of the repository at `repo` on `branch`, stays
/// while a worktree is inside it, ending on `then`, what the person does once
/// it is out; `None` when none is. A worktree inside is found by
/// [`crate::leftover_folders::worktree_inside`]: git's list of `repo`, then the
/// folder itself. Blocking.
pub(crate) fn worktree_inside_keeps(
    repo: &str,
    folder: &str,
    branch: Option<&str>,
    then: &str,
) -> Option<crate::engine::KeptReason> {
    worktree_inside_keeps_but(repo, folder, branch, then, &|_| false)
}

/// [`worktree_inside_keeps`], before anything in `folder` is ended: a
/// worktree `going` says dux is removing already is passed over, since this
/// removal waits for it, and not being able to look through the folder is
/// left to the look for a mount, which walks the same folders and keeps it
/// before anything is ended too. Blocking.
pub(crate) fn worktree_inside_keeps_before_ending(
    repo: &str,
    folder: &str,
    branch: Option<&str>,
    then: &str,
    going: &dyn Fn(&Path) -> bool,
) -> Option<crate::engine::KeptReason> {
    worktree_inside_keeps_but(repo, folder, branch, then, going)
        .filter(crate::engine::KeptReason::keeps_without_failing)
}

fn worktree_inside_keeps_but(
    repo: &str,
    folder: &str,
    branch: Option<&str>,
    then: &str,
    going: &dyn Fn(&Path) -> bool,
) -> Option<crate::engine::KeptReason> {
    let inside = crate::leftover_folders::worktree_inside_but(
        std::path::Path::new(folder),
        Some(std::path::Path::new(repo)),
        crate::leftover_folders::OwnGitFile::IsItself,
        going,
    )?;
    let stays = inside.prose();
    let stays = match branch.filter(|branch| !branch.is_empty()) {
        Some(branch) => stays
            .text(", so this one stays with its branch ")
            .name(branch),
        None => stays.text(", so this one stays"),
    };
    Some(match inside {
        crate::leftover_folders::WorktreeInside::Listed(_)
        | crate::leftover_folders::WorktreeInside::Marked(_) => {
            crate::engine::KeptReason::WorktreeInside(
                stays
                    .text("; move that worktree out with ")
                    .name("git worktree move")
                    .text(" or remove it with ")
                    .name("git worktree remove")
                    .text(format!(", then {then}")),
            )
        }
        crate::leftover_folders::WorktreeInside::Undecided { .. } => {
            crate::engine::KeptReason::AlreadyInstructs(
                stays.text(format!("; make it readable, then {then}")),
            )
        }
    })
}

/// [`worktree_inside_keeps`] for the managed worktree a delete removes, worded
/// for `place`: a deleted project has no worktree manager to go back to.
pub(crate) fn managed_worktree_inside_keeps(
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    place: crate::engine::RemovalPlace,
) -> Option<crate::engine::KeptReason> {
    worktree_inside_keeps(
        project_path,
        &managed.worktree_path,
        Some(&managed.branch_name),
        then_for(place),
    )
}

/// [`managed_worktree_inside_keeps`] before anything is ended, as
/// [`worktree_inside_keeps_before_ending`] says.
pub(crate) fn managed_worktree_inside_keeps_before_ending(
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    place: crate::engine::RemovalPlace,
    going: &dyn Fn(&Path) -> bool,
) -> Option<crate::engine::KeptReason> {
    worktree_inside_keeps_before_ending(
        project_path,
        &managed.worktree_path,
        Some(&managed.branch_name),
        then_for(place),
        going,
    )
}

/// What the person does once a worktree inside one a removal of `place`
/// kept is out of it.
fn then_for(place: crate::engine::RemovalPlace) -> &'static str {
    match place {
        crate::engine::RemovalPlace::Worktree => THEN_FROM_THE_MANAGER,
        crate::engine::RemovalPlace::CreatedFolder => THEN_YOURSELF,
    }
}

/// The next step for a managed worktree kept while its project stays.
const THEN_FROM_THE_MANAGER: &str = "remove this one from the worktree manager";

/// The next step for a folder whose project, and so its manager, is gone.
const THEN_YOURSELF: &str = "delete this one yourself if you no longer want it";

/// `reason`, said of a worktree a project deletion keeps: one that started
/// before the deletion and points at the project's worktree manager, which
/// goes with the project, points at deleting it by hand, or at git's own
/// command for a registration left in place, instead.
pub(crate) fn kept_for_a_deleted_project(
    reason: &crate::engine::KeptReason,
) -> crate::engine::KeptReason {
    use crate::engine::KeptReason;
    use crate::storage::Registration;
    use crate::worktree_manager::UnregisterFrom;
    let registered =
        |branches: &[crate::branch_history::BranchOutcome]| crate::branch_history::FolderGone {
            registration: Registration::Registered,
            branches: branches.to_vec(),
        };
    let prose = match reason {
        KeptReason::WorktreeInside(prose) => prose,
        KeptReason::FolderGone {
            worktree,
            registration: Registration::Registered,
            branches,
            ..
        } => {
            let gone = registered(branches);
            return KeptReason::FolderGone {
                prose: crate::worktree_manager::folder_gone_prose(
                    worktree,
                    &gone,
                    UnregisterFrom::Git,
                ),
                worktree: worktree.clone(),
                registration: gone.registration,
                branches: gone.branches,
            };
        }
        KeptReason::Replaced {
            worktree,
            registration: Registration::Registered,
            branches,
            ..
        } => {
            let gone = registered(branches);
            return KeptReason::Replaced {
                prose: crate::worktree_manager::replaced_prose(
                    worktree,
                    &gone,
                    UnregisterFrom::Git,
                ),
                worktree: worktree.clone(),
                registration: gone.registration,
                branches: gone.branches,
            };
        }
        KeptReason::NeedsInstruction(_)
        | KeptReason::AlreadyInstructs(_)
        | KeptReason::Programs(_)
        | KeptReason::NotTheOneMade(_)
        | KeptReason::FolderGone { .. }
        | KeptReason::Replaced { .. } => return reason.clone(),
    };
    let to_the_manager = format!(", then {THEN_FROM_THE_MANAGER}");
    let mut segments = prose.segments().to_vec();
    if let Some(crate::prose::ProseSegment::Text(last)) = segments.last_mut()
        && *last == to_the_manager
    {
        *last = format!(", then {THEN_YOURSELF}");
    }
    crate::engine::KeptReason::WorktreeInside(crate::prose::Prose::from_segments(segments))
}

/// A worktree a project deletion keeps, as it notes it.
enum KeptByCascade {
    /// A worktree the person made, by path.
    Persons(String),
    /// A worktree dux made with one of the person's inside it, home-shortened,
    /// and why it stays.
    Holding(String, crate::engine::KeptReason),
}

/// Why a project deletion keeps a worktree dux made, on `branch`, while the
/// worktree the person made at `inner` is inside it.
fn persons_worktree_inside_reason(inner: &str, branch: &str) -> crate::engine::KeptReason {
    let reason = crate::prose::Prose::new()
        .text("the worktree you made at ")
        .name(crate::home_path::shorten_home(Path::new(inner)))
        .text(" is inside it, and dux never removes a worktree you made");
    let reason = if branch.is_empty() {
        reason.text(", so this one stays")
    } else {
        reason
            .text(", so this one stays with its branch ")
            .name(branch)
    };
    crate::engine::KeptReason::WorktreeInside(
        reason
            .text("; move that worktree out with ")
            .name("git worktree move")
            .text(format!(", then {THEN_YOURSELF}")),
    )
}

/// What a project removal that keeps every worktree records of one agent's
/// directory: its worktree, kept, and why when it is the person's own; `None`
/// for a standalone folder, which is no worktree.
pub(crate) fn kept_worktree_part(
    session: &crate::model::AgentSession,
) -> Option<crate::operations::OperationPart> {
    let (subject, reason) = match (
        session.workspace.managed_worktree(),
        session.workspace.persons_worktree(),
    ) {
        (Some(managed), _) => (managed, None),
        (None, Some(persons)) => (
            persons,
            Some(crate::operations::PERSONS_OWN_WORKTREE.to_string()),
        ),
        (None, None) => return None,
    };
    Some(crate::operations::OperationPart {
        part: crate::operations::PartKind::Worktree,
        subject: subject.to_string(),
        outcome: crate::operations::PartOutcome::Kept,
        reason,
    })
}

pub(crate) fn removed_agents_detail(removed: usize) -> String {
    match removed {
        0 => String::new(),
        1 => " and its agent".to_string(),
        count => format!(" and its {count} agents"),
    }
}

/// What a project deletion says of the worktrees the person made, which it
/// kept; `article` starts the phrase (`The ` or `the `).
fn persons_worktrees_kept(kept: &[String], article: &str) -> StatusText {
    StatusText::from(crate::project_prose::persons_worktrees_stay_prose(
        kept, article,
    ))
}

/// What a project deletion that removed every worktree it was to remove says:
/// how many went when the person's own stayed, and which of theirs stayed.
fn project_deleted_message(outcome: &ProjectDeletionOutcome, detail: &str) -> StatusText {
    if outcome.kept_own.is_empty() {
        return crate::status_text![
            "Deleted project ",
            q(outcome.project_name.clone()),
            format!("{detail}. Worktrees were removed.")
        ];
    }
    let opening = crate::status_text![
        "Deleted project ",
        q(outcome.project_name.clone()),
        format!("{detail}. ")
    ];
    if outcome.removed == 0 {
        return crate::status_text![
            opening,
            persons_worktrees_kept(&outcome.kept_own, "The "),
            "."
        ];
    }
    crate::status_text![
        opening,
        format!(
            "{} {} removed, and ",
            crate::model::count_words(outcome.removed, "worktree", "worktrees"),
            if outcome.removed == 1 { "was" } else { "were" }
        ),
        persons_worktrees_kept(&outcome.kept_own, "the "),
        "."
    ]
}

/// The final a project deletion ends on.
pub fn project_deletion_final(outcome: &ProjectDeletionOutcome) -> Final {
    if let Some(refusal) = &outcome.refused {
        return Final::error(StatusText::from(
            crate::prose::Prose::new()
                .text("Project ")
                .name(outcome.project_name.clone())
                .text(" was not deleted, and none of its agents was ended. ")
                .then(refusal.clone()),
        ));
    }
    let detail = removed_agents_detail(outcome.agents);
    if let Some((what, error)) = &outcome.persist_failure {
        return Final::error(crate::status_text![
            "Deleted ",
            q(outcome.project_name.clone()),
            format!(
                "{detail} from dux, but updating {what} failed: {error}. The project \
                 may reappear on restart. Check the file is writable."
            )
        ]);
    }
    if outcome.failures.is_empty() && outcome.kept_holding.is_empty() {
        return Final::info(project_deleted_message(outcome, &detail));
    }
    // A worktree that was already gone left nothing for the person to clear.
    let all_already_gone = outcome.failures.is_empty()
        && outcome
            .kept_holding
            .iter()
            .all(|(_, reason)| reason.said() == crate::engine::KeptSaid::AlreadyGone);
    let mut text = if outcome.failures.is_empty() {
        let removed = match outcome.removed {
            0 => String::new(),
            removed => format!(
                " {} {} removed.",
                crate::model::count_words(removed, "worktree", "worktrees"),
                if removed == 1 { "was" } else { "were" }
            ),
        };
        crate::status_text![
            "Deleted project ",
            q(outcome.project_name.clone()),
            format!("{detail}.{removed}")
        ]
    } else {
        project_failures_message(outcome, &detail)
    };
    for (path, reason) in &outcome.kept_holding {
        text = match reason {
            // Whole sentences that name the worktree.
            crate::engine::KeptReason::FolderGone { prose, .. }
            | crate::engine::KeptReason::Replaced { prose, .. } => {
                crate::status_text![text, " ", prose.clone()]
            }
            crate::engine::KeptReason::NeedsInstruction(_)
            | crate::engine::KeptReason::AlreadyInstructs(_)
            | crate::engine::KeptReason::Programs(_)
            | crate::engine::KeptReason::WorktreeInside(_)
            | crate::engine::KeptReason::NotTheOneMade(_) => crate::status_text![
                text,
                " The worktree at ",
                n(path.clone()),
                " was kept: ",
                crate::engine::strip_trailing_period(reason.prose()),
                "."
            ],
        };
    }
    if !outcome.kept_own.is_empty() {
        text = crate::status_text![
            text,
            " ",
            persons_worktrees_kept(&outcome.kept_own, "The "),
            "."
        ];
    }
    if all_already_gone {
        return Final::info(text);
    }
    // Sticky: folders were left behind that the user has to remove by hand.
    Final::warning(text).sticky()
}

/// What a project deletion says when worktrees it was to remove could not be:
/// how many it removed, and each one left with why.
fn project_failures_message(outcome: &ProjectDeletionOutcome, detail: &str) -> StatusText {
    let removed = match outcome.removed {
        0 => String::new(),
        removed => format!(
            " and removed {}",
            crate::model::count_words(removed, "worktree", "worktrees")
        ),
    };
    let mut text = crate::status_text![
        "Deleted project ",
        q(outcome.project_name.clone()),
        format!(
            "{detail}{removed}, but {} could not be removed and {} still on disk: ",
            crate::model::count_words(outcome.failures.len(), "worktree", "worktrees"),
            if outcome.failures.len() == 1 {
                "is"
            } else {
                "are"
            }
        )
    ];
    let needs_count = outcome
        .failures
        .iter()
        .filter(|(_, reason)| matches!(reason, crate::engine::KeptReason::NeedsInstruction(_)))
        .count();
    let all_need_instruction = needs_count == outcome.failures.len();
    let mixed = needs_count > 0 && !all_need_instruction;
    for (index, (path, reason)) in outcome.failures.iter().enumerate() {
        let separator = if index == 0 { "" } else { "; " };
        let inline_instruction =
            if mixed && matches!(reason, crate::engine::KeptReason::NeedsInstruction(_)) {
                "; delete it yourself once nothing is using it"
            } else {
                ""
            };
        text = crate::status_text![
            text,
            separator,
            n(path.clone()),
            " (",
            crate::engine::strip_trailing_period(reason.prose()),
            inline_instruction,
            ")"
        ];
    }
    let ending = if all_need_instruction {
        ". Delete each folder yourself once nothing is using it."
    } else {
        "."
    };
    crate::status_text![text, ending]
}

/// The status a removal shows while it waits for operations in its worktree.
pub fn removal_waiting_message(label: &str, waiting_for: &str) -> StatusText {
    crate::status_text![
        "Removing worktree for agent ",
        q(label.to_string()),
        format!(": waiting for {waiting_for} to finish first\u{2026}")
    ]
}

/// The failure a removal reports when the operations in its worktree did not
/// finish within the wait.
pub(crate) fn removal_wait_expired_message(
    path: &Path,
    waited: Duration,
    still: &str,
) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text(format!(
            "dux waited {} seconds for {still} in ",
            waited.as_secs()
        ))
        .name(crate::home_path::shorten_home(path))
        .text(
            " to finish and it had not, so the worktree was kept. Remove it from the worktree \
               manager once that is done, or raise ",
        )
        .name("removal_wait_seconds")
        .text(" in ")
        .name("config.toml")
        .text(".")
}

impl Engine {
    /// Note that the delete of agent `session_id` ends on the final keyed `key`,
    /// so a removal that outlives its silent folder says how it ended there too.
    pub fn note_delete_final_key(&mut self, session_id: &str, key: &str) {
        self.removal_coordination
            .final_keys
            .insert(session_id.to_string(), key.to_string());
    }

    /// The per-worktree registry, for surfaces and workers that hold paths.
    pub fn worktree_ops(&self) -> &WorktreeOps {
        &self.removal_coordination.ops
    }

    /// Holds `worktree` for a git change made in it (stage, unstage, discard) for
    /// as long as the guard lives; a removal waits for it, or refuses it if under way.
    ///
    /// # Errors
    ///
    /// Returns the refusal sentence when a removal of the worktree is already
    /// under way.
    pub fn hold_for_git_change(
        &self,
        worktree: impl AsRef<Path>,
        what: &str,
    ) -> anyhow::Result<crate::worktree_ops::WorktreeOpGuard> {
        self.worktree_ops()
            .hold(worktree, WorktreeOpKind::GitChange)
            .map_err(|refused| {
                let text = refused.sentence(what);
                match text.prose() {
                    Some(prose) => {
                        anyhow::Error::new(crate::answer::Refused::in_the_way_prose(prose.clone()))
                    }
                    None => anyhow::anyhow!(text.message().to_string()),
                }
            })
    }

    /// Claims everything a startup-command rerun needs before it starts: the
    /// agent's one run at a time, and a hold that makes a removal wait for it.
    ///
    /// # Errors
    ///
    /// Returns the sentence to show when the startup command is already running, a removal
    /// of the worktree is under way, or a look found a folder dux cannot confirm it made there.
    pub fn claim_startup_rerun(
        &self,
        session_id: &str,
        agent_label: &str,
        worktree_path: &str,
    ) -> Result<StartupRerunClaim, StatusText> {
        if let Some(refusal) = self.session_by_id(session_id).and_then(|session| {
            self.replaced_worktree_refusal(session, "rerun its startup command")
        }) {
            return Err(refusal.into());
        }
        let Some(run) = self.process_registry.begin_startup_run(session_id) else {
            return Err(crate::startup::startup_already_running_message(agent_label));
        };
        let hold = self
            .worktree_ops()
            .hold(worktree_path, WorktreeOpKind::StartupCommand)
            .map_err(|refused| refused.sentence("rerun its startup command"))?;
        Ok(StartupRerunClaim { run, hold })
    }

    /// How long a removal waits for operations in its worktree (and a project
    /// deletion for an agent being created in it) before it gives up out loud.
    pub(crate) fn removal_wait(&self) -> Duration {
        Duration::from_secs(u64::from(self.config.removal_wait_seconds))
    }

    /// Registers `path` for the operation behind the in-flight `key`; every path
    /// that clears the key releases it too.
    #[must_use = "a refused hold must be answered, never dropped"]
    pub(crate) fn hold_path_for_in_flight(
        &self,
        key: &InFlightKey,
        path: impl AsRef<Path>,
        kind: WorktreeOpKind,
    ) -> Result<(), HoldRefused> {
        self.removal_coordination
            .ops
            .hold_as(HoldOwner::InFlight(key.clone()), path, kind)
    }

    /// Record an agent create starting, for the project-delete wait, with the
    /// branches its failure deletes, `going`, or `None` when they are not
    /// known yet.
    pub(crate) fn note_create_started(
        &mut self,
        op_id: &str,
        project_id: Option<&str>,
        going: Option<Vec<String>>,
    ) {
        self.removal_coordination
            .creating
            .insert(op_id.to_string(), project_id.map(str::to_string));
        // The branch the create makes holds what it was made from, and a create
        // that fails deletes it: until the create ends, no count in its
        // repository takes it for a branch that stays.
        if let Some(project) = project_id.and_then(|project_id| {
            self.projects
                .iter()
                .find(|project| project.id == project_id)
        }) {
            let ticket = self.removal_coordination.ops.admit_branch_delete(
                Path::new(&project.path),
                going.map_or(
                    crate::worktree_ops::BranchesGoing::Unnamed(
                        crate::branch_history::Deciding::Create,
                    ),
                    crate::worktree_ops::BranchesGoing::Named,
                ),
            );
            self.removal_coordination
                .creates_may_delete
                .insert(op_id.to_string(), ticket);
        }
    }

    /// Record an agent create ending, however it ended: release the path the
    /// create held, and wake a project deletion that was waiting for it.
    pub(crate) fn note_create_finished(&mut self, op_id: &str) {
        drop(self.note_create_finished_holding(op_id));
    }

    /// [`Engine::note_create_finished`], keeping the create's hold on its folder
    /// until the returned guard drops, so a removal finds the hold or the row.
    pub(crate) fn note_create_finished_holding(&mut self, op_id: &str) -> CreateHoldRelease {
        let release = CreateHoldRelease {
            ops: self.removal_coordination.ops.clone(),
            owner: HoldOwner::CreateOp(op_id.to_string()),
        };
        self.removal_coordination.creates_may_delete.remove(op_id);
        let Some(Some(project_id)) = self.removal_coordination.creating.remove(op_id) else {
            return release;
        };
        if self
            .removal_coordination
            .project_deletions
            .get(&project_id)
            .is_some_and(|deletion| deletion.phase == DeletionPhase::AwaitingCreate)
        {
            let _ = self
                .worker_tx
                .send(WorkerEvent::ProjectDeletionContinue { project_id });
        }
        release
    }

    /// Whether an agent is being created in this project right now.
    pub(crate) fn project_has_create_in_flight(&self, project_id: &str) -> bool {
        self.removal_coordination
            .creating
            .values()
            .any(|project| project.as_deref() == Some(project_id))
    }

    /// Whether this project is being deleted.
    pub(crate) fn project_is_being_deleted(&self, project_id: &str) -> bool {
        self.removal_coordination
            .project_deletions
            .contains_key(project_id)
    }

    /// Announces the removal of a deleted agent's worktree at the start of its
    /// delete, so nothing new starts there; the claim travels to the worker.
    pub(crate) fn announce_session_removal(
        &mut self,
        session_id: &str,
        worktree_path: &str,
        label: String,
    ) {
        let claim = self
            .removal_coordination
            .ops
            .announce_removal(worktree_path);
        self.removal_coordination
            .claims
            .insert(session_id.to_string(), claim);
        self.removal_coordination
            .labels
            .insert(session_id.to_string(), label);
    }

    /// `Command::DeleteProject`: deletes a project, every agent in it and their
    /// worktrees through one deferred removal each, under one busy and one final.
    pub(crate) fn delete_project_with_worktrees(
        &mut self,
        project_id: &str,
        project_name: &str,
    ) -> EventReaction {
        if self.project_is_being_deleted(project_id) {
            return EventReaction::Status(StatusUpdate::warning(crate::status_text![
                "Project ",
                q(project_name),
                " is already being deleted. The status line says when it is done."
            ]));
        }
        if self.project_has_launching_tab(project_id) {
            self.declined = Some(crate::wire::NotMade::InTheWay);
            return EventReaction::Status(StatusUpdate::error(crate::status_text![
                "Cannot delete project ",
                q(project_name),
                " while an agent tab is still launching. \
                 Wait a moment, then try again."
            ]));
        }
        let awaiting_create = self.project_has_create_in_flight(project_id);
        let busy = if awaiting_create {
            crate::status_text![
                "Deleting project ",
                q(project_name),
                ": waiting for the agent being created in it to finish first\u{2026}"
            ]
        } else {
            crate::status_text![
                "Deleting project ",
                q(project_name),
                " and removing its worktrees\u{2026}"
            ]
        };
        let op = crate::engine::status_op(busy)
            .resolve_in_handler(project_deletion_final)
            .with_scope(self.current_origin.clone());
        let pending = self.begin_status_op(&op);
        // No new tab may start in an agent that is about to be deleted.
        for session in &self.sessions {
            if session.project_id() == Some(project_id) {
                self.closing_sessions.insert(session.id.clone());
            }
        }
        self.removal_coordination.project_deletions.insert(
            project_id.to_string(),
            ProjectDeletion {
                project_name: project_name.to_string(),
                was_real: self.projects.iter().any(|project| project.id == project_id),
                phase: DeletionPhase::AwaitingCreate,
                op: Some(op),
                pending: HashSet::new(),
                paths: HashMap::new(),
                agents: 0,
                removed: 0,
                failures: Vec::new(),
                kept_holding: Vec::new(),
                kept_own: Vec::new(),
                persist_failure: None,
            },
        );
        if awaiting_create {
            // Bounded: a create that outlasts the wait is caught by the
            // launch-ready defence for a project that no longer exists.
            let tx = self.worker_tx.clone();
            let wait = self.removal_wait();
            let continue_now = WorkerEvent::ProjectDeletionContinue {
                project_id: project_id.to_string(),
            };
            let project_id = project_id.to_string();
            let timer = super::spawn_worker::spawn_engine_thread("dux-deletion-wait", move || {
                std::thread::sleep(wait);
                let _ = tx.send(WorkerEvent::ProjectDeletionContinue { project_id });
            });
            if let Err(err) = timer {
                // Without the timer the deletion proceeds at once, which the
                // launch-ready defence covers a create that outlasts the wait too.
                crate::logger::error(&format!(
                    "Could not start the project deletion's wait: {err}; proceeding now"
                ));
                let _ = self.worker_tx.send(continue_now);
            }
            return EventReaction::Status(pending);
        }
        let mut reactions = vec![EventReaction::Status(pending)];
        reactions.extend(self.proceed_project_deletion(project_id));
        EventReaction::Multi(reactions)
    }

    /// `WorkerEvent::ProjectDeletionContinue`: the create a deletion waited for
    /// finished, or the wait ran out. Idempotent: only the first one proceeds.
    pub(crate) fn process_project_deletion_continue(&mut self, project_id: &str) -> EventReaction {
        EventReaction::Multi(self.proceed_project_deletion(project_id))
    }

    fn proceed_project_deletion(&mut self, project_id: &str) -> Vec<EventReaction> {
        match self
            .removal_coordination
            .project_deletions
            .get_mut(project_id)
        {
            Some(deletion) if deletion.phase == DeletionPhase::AwaitingCreate => {
                deletion.phase = DeletionPhase::CheckingMounts;
            }
            _ => return Vec::new(),
        }
        // Nothing of any agent is ended until no worktree is refused for a mount.
        let worktrees: Vec<std::path::PathBuf> = self
            .sessions
            .iter()
            .filter(|session| session.project_id() == Some(project_id))
            .filter_map(|session| session.workspace.as_managed())
            .map(|managed| std::path::PathBuf::from(&managed.worktree_path))
            .collect();
        if worktrees.is_empty() {
            return self.start_project_removals(project_id);
        }
        if let Err(refusal) = self.spawn_mount_check(
            crate::engine::mount_check::MountCheckSubject::Project(project_id.to_string()),
            worktrees,
        ) {
            return vec![self.refuse_project_deletion(project_id, refusal)];
        }
        Vec::new()
    }

    /// The look for a mount in a project's worktrees ended: the deletion goes
    /// ahead when it found none, and ends with the refusal when it did.
    pub(crate) fn project_mount_check_settled(
        &mut self,
        project_id: &str,
        refusal: Option<crate::prose::Prose>,
    ) -> EventReaction {
        let checking = self
            .removal_coordination
            .project_deletions
            .get(project_id)
            .is_some_and(|deletion| deletion.phase == DeletionPhase::CheckingMounts);
        if !checking {
            return EventReaction::Nothing;
        }
        match refusal {
            Some(refusal) => self.refuse_project_deletion(project_id, refusal),
            None => EventReaction::Multi(self.start_project_removals(project_id)),
        }
    }

    /// End a project deletion that did not start: nothing was ended or removed.
    fn refuse_project_deletion(
        &mut self,
        project_id: &str,
        refusal: crate::prose::Prose,
    ) -> EventReaction {
        let Some(deletion) = self
            .removal_coordination
            .project_deletions
            .remove(project_id)
        else {
            return EventReaction::Nothing;
        };
        for session in &self.sessions {
            if session.project_id() == Some(project_id) {
                self.closing_sessions.remove(&session.id);
            }
        }
        let outcome = ProjectDeletionOutcome {
            project_name: deletion.project_name,
            refused: Some(refusal),
            agents: 0,
            removed: 0,
            failures: Vec::new(),
            kept_holding: Vec::new(),
            kept_own: Vec::new(),
            persist_failure: None,
        };
        deletion.op.map_or(EventReaction::Nothing, |op| {
            op.resolve(&outcome).into_reaction()
        })
    }

    /// The deletion goes ahead: every agent's delete begins, then the project's
    /// records go.
    fn start_project_removals(&mut self, project_id: &str) -> Vec<EventReaction> {
        if let Some(deletion) = self
            .removal_coordination
            .project_deletions
            .get_mut(project_id)
        {
            deletion.phase = DeletionPhase::Removing;
        }
        let session_ids: Vec<String> = self
            .sessions
            .iter()
            .filter(|session| session.project_id() == Some(project_id))
            .map(|session| session.id.clone())
            .collect();
        // The deletion's record names what it removes, here where it happens:
        // after a wait for a create, that is long after the request answered.
        if let Some(op) = self
            .removal_coordination
            .project_deletions
            .get(project_id)
            .and_then(|deletion| deletion.op.as_ref())
        {
            let mut removed = vec![project_id.to_string()];
            removed.extend(session_ids.iter().cloned());
            self.operations.note(
                op.id(),
                &crate::operations::OperationNotes {
                    removed,
                    ..Default::default()
                },
            );
        }
        let (pending, paths, settled) =
            self.start_cascade_agent_deletions(project_id, &session_ids);
        let records_failure = self
            .session_store
            .remove_project_records(project_id)
            .err()
            .map(|error| ("the session database".to_string(), format!("{error:#}")));
        self.remove_project_from_runtime(project_id);
        let was_real = self
            .removal_coordination
            .project_deletions
            .get(project_id)
            .is_some_and(|deletion| deletion.was_real);
        let mut still_writing = None;
        let config_failure = match was_real.then(|| self.persist_project_removal(project_id)) {
            Some(crate::engine::ProjectSave::NotSaved(error)) => {
                Some(("config.toml".to_string(), error))
            }
            Some(crate::engine::ProjectSave::StillWriting(busy)) => {
                still_writing = Some(busy);
                None
            }
            Some(crate::engine::ProjectSave::Saved) | None => None,
        };
        if let Some(deletion) = self
            .removal_coordination
            .project_deletions
            .get_mut(project_id)
        {
            deletion.pending = pending;
            deletion.paths = paths;
            deletion.agents = session_ids.len();
            deletion.persist_failure = records_failure.or(config_failure);
        }
        let mut reactions = settled;
        reactions.push(EventReaction::RebuildLeftItems);
        if let Some(busy) = still_writing {
            reactions.push(EventReaction::Status(busy));
        }
        reactions.extend(self.finish_project_deletion_if_done(project_id));
        reactions
    }

    fn start_cascade_agent_deletions(
        &mut self,
        project_id: &str,
        session_ids: &[String],
    ) -> (HashSet<String>, HashMap<String, String>, Vec<EventReaction>) {
        let mut pending = HashSet::new();
        let mut paths = HashMap::new();
        let mut settled = Vec::new();
        let project_op_key = self
            .removal_coordination
            .project_deletions
            .get(project_id)
            .and_then(|deletion| deletion.op.as_ref())
            .map(|op| op.id().to_string());
        // Decided first, by the rule the dialog showed: each agent leaves
        // memory before the next is looked at.
        let worktrees = crate::project_prose::ProjectWorktrees::of(&self.sessions, project_id);
        for session_id in session_ids {
            let path = self
                .sessions
                .iter()
                .find(|session| &session.id == session_id)
                .map_or_default(|session| session.directory().to_string());
            // A removal of this agent's worktree that is already running reports
            // on its own as the delete it was asked to be: this deletion neither
            // waits for it nor counts it among its own.
            if self.pending_deletions.contains(session_id) {
                self.finish_delete_session_memory(session_id);
                self.closing_sessions.remove(session_id);
                continue;
            }
            // Mark as a cascade member first so immediate occupancy refusals use cascade wording.
            self.removal_coordination
                .cascade_members
                .insert(session_id.clone(), project_id.to_string());
            // A delete of this agent that announced its removal has nothing to
            // start again; it waits here, behind the processes it ends, and its
            // removal completes as one agent of this deletion.
            if self.delete_is_under_way(session_id) {
                pending.insert(session_id.clone());
                paths.insert(session_id.clone(), path);
                self.finish_delete_session_memory(session_id);
                self.closing_sessions.remove(session_id);
                continue;
            }
            // The project's look covered this agent's worktree too, so a delete
            // of it that is still looking ends the agent here instead of
            // outliving the project with a look nothing answers.
            let outcome = if let Some((cleared, outcome)) =
                self.settle_agent_look_for_project(session_id)
            {
                settled.push(cleared);
                // The agent's own delete never starts here, so no surface
                // takes the client following it over; it follows the
                // project's deletion, which ends the agent with it.
                if let Some(key) = &project_op_key {
                    self.operations.hand_off(
                        &crate::engine::mount_check::delete_after_look_key(session_id),
                        key,
                    );
                }
                outcome
            } else {
                let on_delete = self.cascade_worktree_on_delete(project_id, session_id, &worktrees);
                self.begin_delete_session(session_id, on_delete, None)
            };
            match outcome {
                BeginDeleteSessionOutcome::AsyncStarted { .. } => {
                    pending.insert(session_id.clone());
                    paths.insert(session_id.clone(), path);
                }
                BeginDeleteSessionOutcome::Inline { .. } | BeginDeleteSessionOutcome::NotFound => {
                    self.removal_coordination.cascade_members.remove(session_id);
                }
                other => {
                    self.removal_coordination.cascade_members.remove(session_id);
                    crate::logger::warn(&format!(
                        "project delete {project_id}: agent {session_id} was not routed through \
                         a worktree removal ({other:?}); its record goes with the project"
                    ));
                }
            }
            // Remove each agent from memory before the next so shared worktrees are not blocked.
            self.finish_delete_session_memory(session_id);
            self.closing_sessions.remove(session_id);
        }
        (pending, paths, settled)
    }

    /// What a project deletion does with one agent's directory: a managed
    /// worktree goes unless a worktree the person made is inside it, and every
    /// other directory stays. What is kept is noted on the deletion, for its
    /// final and its record.
    fn cascade_worktree_on_delete(
        &mut self,
        project_id: &str,
        session_id: &str,
        worktrees: &crate::project_prose::ProjectWorktrees,
    ) -> crate::engine::WorktreeOnDelete {
        use crate::engine::WorktreeOnDelete;
        use crate::operations::{OperationPart, PartKind, PartOutcome};
        let Some(session) = self
            .sessions
            .iter()
            .find(|session| session.id == session_id)
        else {
            return WorktreeOnDelete::Remove;
        };
        let kept_part = |part, subject: &str, reason: String| OperationPart {
            part,
            subject: subject.to_string(),
            outcome: PartOutcome::Kept,
            reason: Some(reason),
        };
        let (parts, kept) = match (
            session.workspace.persons_worktree(),
            session.workspace.managed_worktree(),
        ) {
            (Some(persons), _) => (
                vec![kept_part(
                    PartKind::Worktree,
                    persons,
                    crate::operations::PERSONS_OWN_WORKTREE.to_string(),
                )],
                KeptByCascade::Persons(persons.to_string()),
            ),
            (None, Some(worktree)) => {
                let Some(inner) = worktrees.persons_inside(worktree) else {
                    return WorktreeOnDelete::Remove;
                };
                let branch = session.branch_name().unwrap_or_default();
                let reason = persons_worktree_inside_reason(inner, branch);
                let mut parts = vec![kept_part(PartKind::Worktree, worktree, reason.plain())];
                if !branch.is_empty() {
                    parts.push(kept_part(PartKind::Branch, branch, reason.plain()));
                }
                (
                    parts,
                    KeptByCascade::Holding(
                        crate::home_path::shorten_home(Path::new(worktree)),
                        reason,
                    ),
                )
            }
            // A standalone agent belongs to no project; its record alone goes.
            (None, None) => return WorktreeOnDelete::Keep,
        };
        let Some(deletion) = self
            .removal_coordination
            .project_deletions
            .get_mut(project_id)
        else {
            return WorktreeOnDelete::Keep;
        };
        match kept {
            KeptByCascade::Persons(path) if !deletion.kept_own.contains(&path) => {
                deletion.kept_own.push(path);
            }
            KeptByCascade::Holding(path, reason)
                if !deletion.kept_holding.iter().any(|(kept, _)| *kept == path) =>
            {
                deletion.kept_holding.push((path, reason));
            }
            KeptByCascade::Persons(_) | KeptByCascade::Holding(..) => {}
        }
        if let Some(op) = deletion.op.as_ref() {
            self.operations.note(
                op.id(),
                &crate::operations::OperationNotes {
                    parts,
                    ..Default::default()
                },
            );
        }
        WorktreeOnDelete::Keep
    }

    /// Whether a delete of this agent is already under way: its worktree
    /// removal announced, or running.
    pub(super) fn delete_is_under_way(&self, session_id: &str) -> bool {
        self.removal_coordination.claims.contains_key(session_id)
            || self.pending_deletions.contains(session_id)
    }

    /// The project checkouts of other projects' agents whose delete, or whose
    /// project's, has not yet decided which branches it removes.
    pub(crate) fn undecided_deletes_elsewhere(&self, project_id: &str) -> Vec<std::path::PathBuf> {
        self.sessions
            .iter()
            .filter_map(|session| {
                let managed = session.workspace.as_managed()?;
                if managed.project_id == project_id {
                    return None;
                }
                let own = self
                    .removal_coordination
                    .mount_checks
                    .contains_key(&session.id)
                    || (self.delete_is_under_way(&session.id)
                        && !self
                            .removal_coordination
                            .running_in_project
                            .contains_key(&session.id)
                        && !self
                            .pending_group_removals
                            .iter()
                            .any(|group| group.removal.session_id == session.id));
                let projects = self
                    .removal_coordination
                    .project_deletions
                    .get(&managed.project_id)
                    .is_some_and(|deletion| deletion.phase != DeletionPhase::Removing);
                if !own && !projects {
                    return None;
                }
                let checkout = self
                    .projects
                    .iter()
                    .find(|project| project.id == managed.project_id)
                    .map_or(managed.worktree_path.as_str(), |project| {
                        project.path.as_str()
                    });
                Some(std::path::PathBuf::from(checkout))
            })
            .collect()
    }

    /// Save the project list without the project being deleted.
    fn persist_project_removal(&mut self, project_id: &str) -> crate::engine::ProjectSave {
        let subject = self
            .removal_coordination
            .project_deletions
            .get(project_id)
            .map_or_else(
                || crate::status_text::StatusText::from("the project removal"),
                |deletion| {
                    crate::status_text!["the removal of project ", q(deletion.project_name.clone())]
                },
            );
        self.persist_project_change(crate::engine::ProjectChange::Removed(project_id), subject)
    }

    fn finish_project_deletion_if_done(&mut self, project_id: &str) -> Option<EventReaction> {
        let done = self
            .removal_coordination
            .project_deletions
            .get(project_id)
            .is_some_and(|deletion| {
                deletion.phase == DeletionPhase::Removing && deletion.pending.is_empty()
            });
        if !done {
            return None;
        }
        let mut deletion = self
            .removal_coordination
            .project_deletions
            .remove(project_id)?;
        let outcome = ProjectDeletionOutcome {
            project_name: deletion.project_name.clone(),
            refused: None,
            agents: deletion.agents,
            removed: deletion.removed,
            failures: std::mem::take(&mut deletion.failures),
            kept_holding: std::mem::take(&mut deletion.kept_holding),
            kept_own: std::mem::take(&mut deletion.kept_own),
            persist_failure: deletion.persist_failure.take(),
        };
        deletion
            .op
            .take()
            .map(|op| op.resolve(&outcome).into_reaction())
    }

    /// A cascade member's worktree removal finished; `None` when the session is
    /// not part of a project deletion, so the single-delete report runs instead.
    pub(crate) fn cascade_removal_completed(
        &mut self,
        session_id: &str,
        failure: Option<&crate::engine::KeptReason>,
    ) -> Option<EventReaction> {
        let project_id = self
            .removal_coordination
            .cascade_members
            .remove(session_id)?;
        if let Some(deletion) = self
            .removal_coordination
            .project_deletions
            .get_mut(&project_id)
        {
            deletion.pending.remove(session_id);
            // The deletion's operation record, when a client asked for one,
            // names each agent's worktree and what became of it.
            if let Some(op) = deletion.op.as_ref() {
                let subject = deletion.paths.get(session_id).cloned().unwrap_or_default();
                let mut parts = vec![match failure {
                    Some(kept) if kept.keeps_without_failing() => {
                        crate::operations::left_worktree_part(&subject, &kept.plain(), kept.said())
                    }
                    failure => crate::operations::OperationPart {
                        part: crate::operations::PartKind::Worktree,
                        subject,
                        outcome: if failure.is_some() {
                            crate::operations::PartOutcome::Failed
                        } else {
                            crate::operations::PartOutcome::Removed
                        },
                        reason: failure.map(crate::engine::KeptReason::plain),
                    },
                }];
                parts.extend(
                    failure
                        .map_or_default(crate::engine::KeptReason::branch_outcomes)
                        .iter()
                        .map(crate::operations::branch_outcome_part),
                );
                self.operations.note(
                    op.id(),
                    &crate::operations::OperationNotes {
                        parts,
                        ..Default::default()
                    },
                );
            }
            if let Some(reason) = failure {
                let path = deletion.paths.get(session_id).map_or_else(
                    || session_id.to_string(),
                    |path| crate::home_path::shorten_home(Path::new(path)),
                );
                // A worktree kept for one inside it, or because it is not the one dux made, is
                // kept, not one that could not be removed.
                if reason.keeps_without_failing() {
                    deletion
                        .kept_holding
                        .push((path, kept_for_a_deleted_project(reason)));
                } else {
                    deletion.failures.push((path, reason.clone()));
                }
            } else {
                deletion.removed += 1;
            }
        }
        Some(
            self.finish_project_deletion_if_done(&project_id)
                .unwrap_or(EventReaction::Nothing),
        )
    }

    /// A cascade member's removal is waiting for operations in its worktree.
    pub(crate) fn cascade_removal_waiting(
        &self,
        session_id: &str,
        waiting_for: &str,
    ) -> Option<EventReaction> {
        let project_id = self.removal_coordination.cascade_members.get(session_id)?;
        let deletion = self
            .removal_coordination
            .project_deletions
            .get(project_id)?;
        let path = deletion
            .paths
            .get(session_id)
            .map_or_default(|path| crate::home_path::shorten_home(Path::new(path)));
        let op = deletion.op.as_ref()?;
        Some(EventReaction::Status(op.progress(crate::status_text![
            "Deleting project ",
            q(deletion.project_name.clone()),
            ": waiting for ",
            waiting_for.to_string(),
            " in ",
            n(path),
            " to finish before removing it\u{2026}"
        ])))
    }

    /// Stops an agent that finished launching for a project deleted while it was
    /// being created, through the same deferred path a delete takes.
    pub(crate) fn stop_create_for_deleted_project(
        &mut self,
        session: &crate::model::AgentSession,
        tab_id: &crate::ids::TabId,
        client: crate::pty::PtyClient,
        repo_path: &str,
        ownership: crate::agent_job::WorktreeOwnership,
    ) -> StatusText {
        let owns_worktree = ownership == crate::agent_job::WorktreeOwnership::CreatedByThisJob;
        let label = session.display_label();
        let taken_back = session.workspace.as_managed().filter(|_| owns_worktree);
        let removal = match taken_back {
            Some(managed) => {
                self.announce_session_removal(&session.id, &managed.worktree_path, label.clone());
                Some(super::DeferredWorktreeRemoval {
                    session_id: session.id.clone(),
                    project_path: repo_path.to_string(),
                    managed: managed.clone(),
                    // Nobody was asked: only the branch dux just made goes.
                    branches: crate::branch_history::BranchPlan::legacy(
                        managed,
                        Some(session.created_at),
                        None,
                    ),
                    busy_message: crate::status_text![
                        "Removing worktree for agent ",
                        q(label.clone()),
                        "\u{2026}"
                    ],
                    processes: super::RemovalProcesses::none(),
                })
            }
            _ => None,
        };
        let folder = crate::home_path::shorten_home(Path::new(session.directory()));
        let branch_note = match taken_back {
            Some(managed) if managed.branch_provenance.dux_may_delete_branch() => {
                crate::status_text![
                    " and the branch ",
                    q(managed.branch_name.clone()),
                    " it minted"
                ]
            }
            Some(managed) => crate::status_text![
                "; the branch ",
                q(managed.branch_name.clone()),
                " already existed, so it is kept"
            ],
            _ => crate::status_text![""],
        };
        crate::logger::warn(&format!(
            "agent {} finished launching after its project was deleted; stopping it",
            session.id
        ));
        // The process joins the providers map only to be handed to the deferred
        // close, which takes it out again.
        let process = client.process_session();
        self.providers.insert(tab_id.clone(), client);
        let owner = super::TerminatingOwner {
            session_id: session.id.clone(),
            provider: Some(session.provider.clone()),
        };
        match removal {
            Some(mut removal) => {
                let targets: Vec<_> = self
                    .move_provider_to_terminating(tab_id, label.clone(), Some(owner))
                    .into_iter()
                    .collect();
                let pending_ids = if targets.is_empty() {
                    HashSet::new()
                } else {
                    HashSet::from([tab_id.as_str().to_string()])
                };
                removal.processes = self.removal_processes_for(process.into_iter().collect());
                self.record_and_park_removal(&label, removal, targets, pending_ids);
            }
            None => {
                self.begin_close_provider(tab_id, label.clone(), Some(owner));
            }
        }
        let stopped = crate::status_text![
            "Agent ",
            q(label.clone()),
            " finished starting after its project was deleted, so dux stopped it."
        ];
        if let Some(worktree) = session.workspace.persons_worktree() {
            crate::agent_job::persons_worktree_left_told(stopped, Path::new(worktree))
        } else if taken_back.is_some() {
            crate::status_text![
                "Agent ",
                q(label),
                " finished starting after its project was deleted, so dux stopped it and is \
                 removing the worktree it made at ",
                n(folder),
                branch_note,
                "."
            ]
        } else {
            crate::status_text![
                stopped,
                " Its worktree at ",
                n(folder),
                " existed before this agent, so it was left in place."
            ]
        }
    }

    /// Decides a worktree-manager removal against live state; an occupant, a
    /// create or a removal under way refuses it. An admitted removal is
    /// announced on the worker, once git has listed the worktree.
    /// What the person was asked, `asked`, is held against who made the
    /// worktree once git has listed it.
    pub fn admit_manager_removal(
        &self,
        project_id: &str,
        requested: &Path,
        asked: crate::worktree_manager::RemovalAsked,
    ) -> Option<crate::worktree_manager::RemovalAdmission> {
        use crate::worktree_manager::{AdmittedRemoval, RemovalAdmission, RemovalOutcome};
        let _quiet = crate::folder_wait::ask_nothing();
        let project = self
            .projects
            .iter()
            .find(|project| project.id == project_id)?
            .clone();
        // Nothing is claimed for a path that cannot be a worktree dux made in its
        // worktree folder, under this project's name or another's, as a renamed
        // project's; git's listing and dux's records decide the rest on the worker.
        if !could_be_duxs_worktree(&self.paths.worktrees_root, &project, requested) {
            return Some(RemovalAdmission::Refused(RemovalOutcome::NotManaged));
        }
        // The claim is taken on the worker, once git's listing has confirmed the
        // path is a worktree of this project, and re-validated under it.
        if self.removal_coordination.ops.is_being_removed(requested) {
            return Some(RemovalAdmission::Refused(RemovalOutcome::BeingRemoved));
        }
        // The one occupancy question every removal asks, with stopping
        // processes in the way: the manager ends nothing.
        if let Some(occupant) = self.folder_occupant(
            requested,
            None,
            super::pending_removals::StoppingProcesses::Occupy,
        ) {
            let outcome = match occupant {
                super::pending_removals::Occupant::Agent { exact: true, .. }
                | super::pending_removals::Occupant::BeingCreated => RemovalOutcome::Attached,
                other => RemovalOutcome::Busy {
                    reason: other.reason_for(requested),
                },
            };
            return Some(RemovalAdmission::Refused(outcome));
        }
        // A question about the programs in this worktree is settled by its
        // removal: any surface still asking it closes, and the removal asks
        // again if they are still there.
        self.settle_stop_programs(crate::folder_programs::Settled::Worktree(
            requested.to_string_lossy().into_owned(),
        ));
        // From here until the removal ends, the branch it may delete counts as
        // going for a delete of a project of the same repository.
        let branch =
            (asked.branch() == crate::worktree_manager::BranchRemoval::Delete).then(|| {
                self.removal_coordination.ops.admit_branch_delete(
                    Path::new(&project.path),
                    crate::worktree_ops::BranchesGoing::Unnamed(
                        crate::branch_history::Deciding::Delete,
                    ),
                )
            });
        Some(RemovalAdmission::Admitted(Box::new(AdmittedRemoval {
            ops: self.removal_coordination.ops.clone(),
            branch,
            project,
            paths: self.paths.clone(),
            requested: requested.to_path_buf(),
            asked,
            wait: self.removal_wait(),
            processes: super::RemovalProcesses {
                sessions: self.process_sessions_in(requested),
                grace: self.individual_close_grace(),
                ..super::RemovalProcesses::none()
            },
            registry: self.process_registry.clone(),
            told: self.worker_tx.clone(),
            late_key: None,
        })))
    }
}

impl Engine {
    /// Decides a Delete folder request against live state, as
    /// [`Self::admit_manager_removal`] does; `None` for an unknown project.
    pub fn admit_leftover_removal(
        &self,
        project_id: &str,
        requested: &Path,
        delete_branches: Vec<String>,
    ) -> Option<crate::leftover_folders::LeftoverAdmission> {
        use crate::leftover_folders::{
            AdmittedLeftoverRemoval, LeftoverAdmission, LeftoverRemovalOutcome,
        };
        let _quiet = crate::folder_wait::ask_nothing();
        let project = self
            .projects
            .iter()
            .find(|project| project.id == project_id)?
            .clone();
        // A folder that holds the project's own repository is refused with that
        // reason, before the containment rule says the same thing less truthfully.
        if crate::worktree_ops::folder_contains(requested, Path::new(&project.path)) {
            return Some(LeftoverAdmission::Refused(
                LeftoverRemovalOutcome::HoldsProjectCheckout,
            ));
        }
        if !could_be_managed_worktree(&self.paths.worktrees_root, &project, requested) {
            return Some(LeftoverAdmission::Refused(
                LeftoverRemovalOutcome::NotManaged,
            ));
        }
        if self.removal_coordination.ops.is_being_removed(requested) {
            return Some(LeftoverAdmission::Refused(
                LeftoverRemovalOutcome::BeingRemoved,
            ));
        }
        if let Some(occupant) = self.folder_occupant(
            requested,
            None,
            super::pending_removals::StoppingProcesses::Occupy,
        ) {
            return Some(LeftoverAdmission::Refused(LeftoverRemovalOutcome::Busy {
                reason: occupant.reason_for(requested),
            }));
        }
        // A question about the programs in this folder is settled by its
        // removal, as the worktree manager's is.
        self.settle_stop_programs(crate::folder_programs::Settled::Worktree(
            requested.to_string_lossy().into_owned(),
        ));
        // The ticked branches count as going for a delete of a project of the
        // same repository from here until the delete ends.
        let branches = (!delete_branches.is_empty()).then(|| {
            self.removal_coordination.ops.admit_branch_delete(
                Path::new(&project.path),
                crate::worktree_ops::BranchesGoing::Named(delete_branches.clone()),
            )
        });
        Some(LeftoverAdmission::Admitted(Box::new(
            AdmittedLeftoverRemoval {
                ops: self.removal_coordination.ops.clone(),
                _branches: branches,
                project,
                paths: self.paths.clone(),
                requested: requested.to_path_buf(),
                delete_branches,
                wait: self.removal_wait(),
                registry: self.process_registry.clone(),
                told: self.worker_tx.clone(),
                late_key: None,
            },
        )))
    }
}

/// Whether `requested` can be one of `project`'s managed worktrees, from paths
/// alone; the full answer is git's listing.
fn could_be_managed_worktree(
    worktrees_root: &Path,
    project: &crate::model::Project,
    requested: &Path,
) -> bool {
    let managed_root = worktrees_root.join(&project.name);
    crate::worktree_ops::folder_contains(&managed_root, requested)
        && crate::worktree_ops::path_key(requested) != crate::worktree_ops::path_key(&managed_root)
        && !crate::worktree_ops::folder_contains(requested, Path::new(&project.path))
}

/// Whether `requested` can be a worktree dux made for `project` in its worktree
/// folder, under any project's name, from paths alone; the full answer is git's
/// listing and dux's records.
fn could_be_duxs_worktree(
    worktrees_root: &Path,
    project: &crate::model::Project,
    requested: &Path,
) -> bool {
    crate::worktree_ops::folder_contains(worktrees_root, requested)
        && crate::worktree_ops::path_key(requested) != crate::worktree_ops::path_key(worktrees_root)
        && !crate::worktree_ops::folder_contains(requested, Path::new(&project.path))
}

/// Releases a create's hold on its folder when dropped; see
/// [`Engine::note_create_finished_holding`].
#[must_use = "dropping the guard releases the create's hold at once"]
pub(crate) struct CreateHoldRelease {
    ops: crate::worktree_ops::WorktreeOps,
    owner: HoldOwner,
}

impl Drop for CreateHoldRelease {
    fn drop(&mut self) {
        self.ops.release_owner(&self.owner);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::*;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::engine::{Command, RemovedBranches};
    use crate::statusline::StatusTone;
    use crate::worker::WorkerEvent;
    use crate::worktree_ops::WorktreeOpKind;

    fn git(dir: &Path, args: &[&str]) {
        let out = crate::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn branch_exists(repo: &Path, branch: &str) -> bool {
        crate::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "show-ref",
                "--verify",
                "--quiet",
            ])
            .arg(format!("refs/heads/{branch}"))
            .status()
            .unwrap()
            .success()
    }

    /// A repository registered as project `p1`, and one dux-made worktree per
    /// name, each on its own dux-minted branch, each an agent `s-<name>`.
    fn world(engine: &mut Engine, root: &Path, names: &[&str]) -> (PathBuf, Vec<PathBuf>) {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("f.txt"), "hi").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);
        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut worktrees = Vec::new();
        for name in names {
            // Under dux's worktrees root for this project, as dux makes them.
            let worktree = root.join("worktrees").join("p1-name").join(name);
            crate::test_git::add_dux_worktree(
                &repo,
                name,
                &worktree,
                &engine.paths.sessions_db_path,
                "p1",
            );
            let mut session = sample_session(&format!("s-{name}"), "p1", name);
            if let Some(managed) = session.workspace.as_managed_mut() {
                managed.worktree_path = worktree.to_string_lossy().into_owned();
            }
            engine.sessions.push(session);
            worktrees.push(worktree);
        }
        (repo, worktrees)
    }

    /// Process worker events until one matches, and answer that event's
    /// reaction. Everything before it is processed too, as a surface would.
    fn pump_until(engine: &mut Engine, matches: impl FnMut(&WorkerEvent) -> bool) -> EventReaction {
        pump_collect(engine, matches).pop().unwrap()
    }

    /// The same, answering every reaction processed on the way, the matching
    /// one last.
    fn pump_collect(
        engine: &mut Engine,
        mut matches: impl FnMut(&WorkerEvent) -> bool,
    ) -> Vec<EventReaction> {
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            let hit = matches(&event);
            seen.push(engine.process_worker_event(event));
            if hit {
                return seen;
            }
        }
        panic!("the expected worker event never arrived");
    }

    fn statuses(reaction: &EventReaction) -> Vec<StatusUpdate> {
        match reaction {
            EventReaction::Status(status) => vec![status.clone()],
            EventReaction::Multi(all) => all.iter().flat_map(statuses).collect(),
            _ => Vec::new(),
        }
    }

    fn is_completion(event: &WorkerEvent) -> bool {
        matches!(event, WorkerEvent::WorktreeRemoveCompleted { .. })
    }

    fn is_waiting(event: &WorkerEvent) -> bool {
        matches!(event, WorkerEvent::WorktreeRemoveWaiting { .. })
    }

    /// A delete of an agent with nothing running removes its worktree at once,
    /// before the surface notes the key of its final; once the removal ends,
    /// dux keeps nothing of that key.
    #[test]
    fn a_finished_removal_keeps_no_key_for_its_final() {
        let (mut engine, tmp) = test_engine();
        let _ = world(&mut engine, tmp.path(), &["agent"]);
        let outcome =
            engine.begin_delete_session("s-agent", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        engine.note_delete_final_key("s-agent", "op-the-delete");
        let _ = pump_until(&mut engine, is_completion);
        assert!(engine.removal_coordination.final_keys.is_empty());
    }

    /// A delete that finds a pull running in the worktree waits for it, says so,
    /// and removes the worktree once the pull's completion lands.
    #[test]
    fn a_removal_waits_for_a_pull_running_in_the_worktree() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = &worktrees[0];
        let pull = InFlightKey::Pull(worktree.to_string_lossy().into_owned());
        engine.mark_in_flight(pull.clone());
        engine
            .hold_path_for_in_flight(&pull, worktree, WorktreeOpKind::Pull)
            .unwrap();

        let outcome =
            engine.begin_delete_session("s-agent", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        let waiting = pump_until(&mut engine, is_waiting);
        let EventReaction::WorktreeRemoveWaiting { message, .. } = waiting else {
            panic!("a waiting removal tells its surface what it waits for");
        };
        assert!(
            message.to_string().contains("waiting for a pull"),
            "{message}"
        );
        assert!(worktree.exists(), "nothing is removed while the pull runs");
        assert!(
            engine
                .worker_rx
                .recv_timeout(Duration::from_millis(500))
                .is_err(),
            "the removal must not finish while the pull holds the worktree"
        );
        assert!(worktree.exists(), "nothing is removed while the pull runs");

        engine.clear_in_flight(&pull);
        let done = pump_until(&mut engine, is_completion);
        assert!(matches!(
            done,
            EventReaction::WorktreeRemoveSucceeded { .. }
        ));
        assert!(!worktree.exists());
        assert!(!branch_exists(&repo, "agent"));
    }

    /// A rename running when the delete began moves the branch; the removal
    /// deletes it by its new name rather than leaving it and deleting a name
    /// that is already gone.
    #[test]
    fn a_removal_deletes_the_branch_by_the_name_a_running_rename_gave_it() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["old"]);
        let worktree = worktrees[0].clone();
        let crate::engine::BranchRenamePlan::RenameBranch(dispatch) = engine.prepare_branch_rename(
            "s-old",
            "new",
            crate::engine::BranchRename::AlsoTheBranch,
        ) else {
            panic!("a real rename is planned");
        };
        engine.mark_in_flight(InFlightKey::BranchRename("s-old".into()));

        assert!(matches!(
            engine.begin_delete_session("s-old", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        pump_until(&mut engine, is_waiting);

        // The rename worker finishes and its completion lands.
        crate::git::rename_branch(&worktree, "old", "new").unwrap();
        engine.process_worker_event(WorkerEvent::BranchRenameCompleted {
            session_id: "s-old".into(),
            new_branch: dispatch.new_branch.clone(),
            previous_title: dispatch.previous_title.clone(),
            result: Ok(()),
            status: crate::engine::ResolvedFinal::new("k", crate::engine::Final::clear()),
        });
        // The recorded request follows the rename too, so a crash before the
        // removal runs still deletes the branch by its new name next start.
        let pending = engine
            .session_store
            .load_pending_worktree_removals()
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].managed.branch_name, "new");

        let done = pump_until(&mut engine, is_completion);
        assert!(matches!(
            done,
            EventReaction::WorktreeRemoveSucceeded { .. }
        ));
        assert!(!worktree.exists());
        assert!(!branch_exists(&repo, "new"), "the renamed branch goes too");
        assert!(!branch_exists(&repo, "old"));
    }

    /// A delete during "Recreate the working copy" waits for the recreate, then
    /// removes the copy it put back, instead of removing the missing folder and
    /// leaving the recreated one behind: the recreate has recorded the folder it made by the
    /// time it lets go of the path the delete waits on.
    #[test]
    fn a_delete_waits_for_a_recreate_and_removes_the_recreated_copy() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        engine
            .session_store
            .create_session(&engine.sessions[0])
            .unwrap();
        // The copy is gone, and a recreate is running for it.
        git(
            &repo,
            &["worktree", "remove", "--force", worktree.to_str().unwrap()],
        );
        let recreate = InFlightKey::RecreateWorkingCopy("s-agent".into());
        engine.mark_in_flight(recreate.clone());
        engine
            .hold_path_for_in_flight(&recreate, &worktree, WorktreeOpKind::RecreateWorkingCopy)
            .unwrap();

        assert!(matches!(
            engine.begin_delete_session("s-agent", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        pump_until(&mut engine, is_waiting);

        // The recreate's checkout lands, then its completion.
        git(
            &repo,
            &["worktree", "add", worktree.to_str().unwrap(), "agent"],
        );
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let db = engine.paths.sessions_db_path.clone();
        crate::engine::in_flight_hooks::ON_RELEASE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((
                recreate.clone(),
                Box::new(move || {
                    let store = crate::storage::SessionStore::open_live(&db).unwrap();
                    let record = store.agent_worktree_record("s-agent").unwrap().unwrap();
                    let _ = seen_tx.send(store.worktree_record_recreations_for_tests(record));
                }),
            ));
        engine.process_worker_event(WorkerEvent::WorkingCopyRecreated {
            session_id: "s-agent".into(),
            identity: crate::leftover_folders::folder_identity(&worktree).unwrap(),
            outcome: Ok(crate::working_copy::RecreatedBranch::CheckedOut),
        });

        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)),
            Ok(1),
            "the recreate let go of the path before it recorded the folder it made"
        );

        pump_until(&mut engine, is_completion);
        assert!(!worktree.exists(), "the recreated copy is removed too");
    }

    /// A process the agent started in `folder`: a session leader, as a
    /// provider's shell is, so the removal counts it as the agent's.
    fn spawn_sleeper(folder: &Path) -> std::process::Child {
        let mut sleeper = std::process::Command::new("sh");
        sleeper
            .args(["-c", "sleep 30"])
            .current_dir(folder)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            use std::os::unix::process::CommandExt;
            sleeper.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        sleeper.spawn().expect("spawn a process in the worktree")
    }

    /// The removal's view of the process `sleeper` runs, which it would end.
    fn processes_running(sleeper: &std::process::Child) -> crate::engine::RemovalProcesses {
        let sessions = vec![crate::process_sessions::ProcessSession::started_now(
            sleeper.id(),
        )];
        let snapshot = std::sync::Arc::new(std::sync::OnceLock::new());
        let _ = snapshot.set(crate::process_sessions::snapshot(&sessions));
        crate::engine::RemovalProcesses {
            sessions,
            snapshot,
            grace: Duration::ZERO,
        }
    }

    /// Deleting an agent whose worktree holds another filesystem mounted inside
    /// it keeps the worktree and the agent's process: git's `--force` would
    /// delete what is on the other filesystem, so the mount is found before
    /// anything in the folder is ended.
    #[test]
    fn a_delete_keeps_a_worktree_with_a_mount_inside_it() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        std::fs::create_dir_all(worktree.join("deep/mnt")).unwrap();
        std::fs::write(worktree.join("deep/mnt/theirs.txt"), "keep").unwrap();
        let mut sleeper = spawn_sleeper(&worktree);
        let processes = processes_running(&sleeper);
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        let claim = engine.removal_coordination.ops.announce_removal(&worktree);
        let mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);
        let refused = crate::engine::perform_deferred_removal(
            "s-agent",
            &engine.projects[0].path,
            &managed,
            &crate::branch_history::BranchPlan::legacy(&managed, None, None),
            &processes,
            crate::engine::RemovalCoordinationInputs {
                claim,
                wait: Duration::from_secs(1),
                waiting_tx: None,
                registry: engine.process_registry.clone(),
                live: engine.process_registry.clone(),
                db_path: engine.paths.sessions_db_path.clone(),
            },
        )
        .expect_err("a worktree with a mount inside it is kept");
        drop(mounted);

        let text = refused.message();
        assert!(
            text.contains(&worktree.join("deep/mnt").display().to_string()),
            "{text}"
        );
        assert!(
            text.contains("another filesystem is mounted inside it"),
            "{text}"
        );
        assert!(text.contains("Unmount it and try again"), "{text}");
        assert!(
            sleeper.try_wait().unwrap().is_none(),
            "the agent's process was ended"
        );
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        assert!(worktree.join("deep/mnt/theirs.txt").exists(), "{text}");
        assert!(branch_exists(&repo, "agent"), "its branch is kept too");
    }

    /// git hangs on a worktree that is being removed, as when its drive dies
    /// half way, and the drive then stays silent: the delete ends with an answer
    /// that names the folder, not a busy status that stays, and once git answers
    /// the removal goes on and says so under the delete's key, replacing it.
    #[test]
    fn a_removal_whose_drive_dies_half_way_ends_with_an_answer() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        engine.note_delete_final_key("s-agent", "op-the-delete");
        let mut hangs = crate::folder_wait::GitHangs::at(&repo);
        let _ = engine.dispatch_deferred_worktree_removal(crate::engine::DeferredWorktreeRemoval {
            session_id: "s-agent".to_string(),
            project_path: engine.projects[0].path.clone(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, None),
            managed,
            busy_message: "Removing\u{2026}".into(),
            processes: crate::engine::RemovalProcesses::none(),
        });
        // The removal reaches git, which hangs, before the drive goes silent.
        hangs.wait_for_git();
        let dead = crate::folder_wait::silence(&worktrees[0]);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let ended = loop {
            dead.pass_the_wait();
            match engine.worker_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(crate::worker::WorkerEvent::WorktreeRemoveCompleted { result, .. }) => {
                    break result;
                }
                _ => assert!(
                    std::time::Instant::now() < deadline,
                    "the removal stayed busy"
                ),
            }
        };
        let said = ended.expect_err("it did not finish").message().to_string();
        assert!(said.contains("stopped answering"), "{said}");
        assert!(said.contains("network share"), "{said}");

        drop((dead, hangs));
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(crate::worker::WorkerEvent::PollerStatus(status)) =
                engine.worker_rx.recv_timeout(Duration::from_millis(100))
            {
                assert!(status.message.contains("Finished removing"), "{status:?}");
                assert_eq!(status.key.as_deref(), Some("op-the-delete"));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the removal never went on"
            );
        }
        assert!(!worktrees[0].exists());
    }

    /// Another agent's folder is on a drive that went silent before dux ever
    /// heard where it leads, so it may lead into the worktree being removed:
    /// the delete keeps the worktree, and says which folder did not answer and
    /// what to do.
    #[test]
    fn a_removal_beside_a_folder_dux_never_heard_keeps_the_worktree_and_says_why() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let far = tmp.path().join("far");
        std::fs::create_dir_all(&far).unwrap();
        let mut other = sample_session("s-other", "p1", "other");
        if let Some(managed) = other.workspace.as_managed_mut() {
            managed.worktree_path = far.to_string_lossy().into_owned();
        }
        engine.sessions.push(other);
        let dead = crate::folder_wait::silence(&far);
        let _waiting = crate::folder_wait::look(&far);
        dead.pass_the_wait();
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        let _ = engine.dispatch_deferred_worktree_removal(crate::engine::DeferredWorktreeRemoval {
            session_id: "s-agent".to_string(),
            project_path: engine.projects[0].path.clone(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, None),
            managed,
            busy_message: "Removing\u{2026}".into(),
            processes: crate::engine::RemovalProcesses::none(),
        });
        let ended = loop {
            if let crate::worker::WorkerEvent::WorktreeRemoveCompleted { result, .. } = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(15))
                .expect("the removal ends")
            {
                break result;
            }
        };
        drop(dead);
        let said = ended
            .expect_err("the worktree is kept")
            .message()
            .to_string();
        let shown = crate::home_path::shorten_home(&worktrees[0]);
        assert!(
            said.starts_with(&format!("Kept the worktree at {shown}: the folder ")),
            "{said}"
        );
        assert!(
            said.contains("did not answer, and dux has never learned where it leads"),
            "{said}"
        );
        assert!(said.contains("s-other"), "{said}");
        assert!(said.contains("network share"), "{said}");
        assert!(worktrees[0].exists());
    }

    /// Deleting an agent while dux cannot tell whether a mount is inside its
    /// worktree keeps the worktree and the agent's process, and the refusal
    /// says what the search ran into rather than blaming the system.
    #[test]
    fn a_delete_whose_mount_cannot_be_told_says_why_and_ends_nothing() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            eprintln!("SKIPPED: root reads every folder");
            return;
        }
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        let closed = worktree.join("deep/closed");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut sleeper = spawn_sleeper(&worktree);
        let processes = processes_running(&sleeper);
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        let claim = engine.removal_coordination.ops.announce_removal(&worktree);
        let refused = crate::engine::perform_deferred_removal(
            "s-agent",
            &engine.projects[0].path,
            &managed,
            &crate::branch_history::BranchPlan::legacy(&managed, None, None),
            &processes,
            crate::engine::RemovalCoordinationInputs {
                claim,
                wait: Duration::from_secs(1),
                waiting_tx: None,
                registry: engine.process_registry.clone(),
                live: engine.process_registry.clone(),
                db_path: engine.paths.sessions_db_path.clone(),
            },
        )
        .expect_err("a worktree dux cannot read is kept");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();

        let text = refused.message();
        assert!(
            text.contains(&format!(
                "was not removed: dux could not open {}",
                closed.display()
            )),
            "{text}"
        );
        assert!(
            text.contains("so dux cannot tell whether another filesystem is mounted in it"),
            "{text}"
        );
        assert!(text.contains("Fix that and try again"), "{text}");
        assert!(!text.contains("on this system"), "{text}");
        assert!(!text.contains("Unmount"), "{text}");
        assert!(
            sleeper.try_wait().unwrap().is_none(),
            "the agent's process was ended"
        );
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        assert!(worktree.exists(), "{text}");
        assert!(branch_exists(&repo, "agent"), "its branch is kept too");
    }

    /// Every status the reactions carry, errors last.
    fn pump_for_a_refusal(engine: &mut Engine) -> Vec<StatusUpdate> {
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            let reaction = engine.process_worker_event(event);
            let refused = statuses(&reaction)
                .iter()
                .any(|status| status.tone == StatusTone::Error);
            seen.extend(statuses(&reaction));
            if refused {
                break;
            }
        }
        seen
    }

    /// An agent with a live provider tab and a companion terminal in `worktree`,
    /// answering the process number of each.
    fn running_in(engine: &mut Engine, worktree: &Path) -> Vec<u32> {
        let tab = crate::engine::test_support::spawn_cat(worktree);
        let tab_process = tab.process_session().expect("a session").sid;
        engine
            .providers
            .insert(crate::ids::TabId::new("s-agent-slot"), tab);
        let terminal = crate::engine::test_support::spawn_cat(worktree);
        let terminal_process = terminal.process_session().expect("a session").sid;
        engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::model::CompanionTerminal {
                owner: crate::model::TerminalOwner::Session("s-agent".to_string()),
                label: "shell".to_string(),
                foreground_cmd: None,
                client: terminal,
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        vec![tab_process, terminal_process]
    }

    /// Whether every program of the agent still runs, and nothing was handed to
    /// the reaper.
    fn agent_still_runs(engine: &mut Engine) -> bool {
        let tab = engine
            .providers
            .get_mut(crate::ids::TabIdRef::new("s-agent-slot"))
            .is_some_and(|pty| pty.try_wait().is_none());
        let terminal = engine
            .companion_terminals
            .get_mut("term-1")
            .is_some_and(|terminal| terminal.client.try_wait().is_none());
        tab && terminal
            && engine.terminating_ptys.is_empty()
            && engine.pending_group_removals.is_empty()
            && engine.sessions.iter().any(|s| s.id == "s-agent")
    }

    /// Deleting an agent whose worktree is refused for a mount leaves the agent
    /// exactly as it was: its tab, its terminal and its startup command keep
    /// running and it stays in the list, because the mount is found before
    /// anything is ended.
    #[test]
    fn a_delete_refused_for_a_mount_leaves_the_agent_running_and_listed() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        std::fs::create_dir_all(worktree.join("deep/mnt")).unwrap();
        running_in(&mut engine, &worktree);
        let run = engine
            .process_registry
            .begin_startup_run("s-agent")
            .expect("no startup command runs yet");
        let mut startup = spawn_sleeper(&worktree);
        assert!(
            !run.register_session(
                crate::process_sessions::ProcessSession::started_now(startup.id()),
                &worktree,
                None,
            ),
            "the agent was already deleted"
        );
        let _mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);

        engine
            .apply(Command::BeginDeleteSession {
                session_id: "s-agent".to_string(),
                delete_worktree: true,
                delete_branch: None,
                branches: None,
                delete_folder: None,
            })
            .unwrap();
        assert!(
            agent_still_runs(&mut engine),
            "nothing is ended while the worktree is looked at"
        );
        let said = pump_for_a_refusal(&mut engine);
        let refusal = said
            .iter()
            .find(|status| status.tone == StatusTone::Error)
            .expect("the delete says it was refused");
        assert!(
            refusal
                .message
                .contains("another filesystem is mounted inside it"),
            "{refusal:?}"
        );
        assert!(agent_still_runs(&mut engine));
        assert!(
            !engine.closing_sessions.contains("s-agent")
                && !engine.pending_deletions.contains("s-agent"),
            "the agent can be used and deleted again"
        );
        assert!(
            engine.process_registry.startup_running("s-agent")
                && startup.try_wait().unwrap().is_none(),
            "the agent's startup command was ended by the refusal"
        );
        assert!(worktree.join("deep/mnt").exists());
        drop(run);
        let _ = startup.kill();
        let _ = startup.wait();
    }

    /// A delete whose worktree has no mount in it ends nothing while it looks,
    /// then ends the agent's programs and goes on to remove the worktree.
    #[test]
    fn a_delete_with_no_mount_goes_ahead_once_the_look_ends() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        running_in(&mut engine, &worktrees[0]);

        let begun = engine
            .apply(Command::BeginDeleteSession {
                session_id: "s-agent".to_string(),
                delete_worktree: true,
                delete_branch: None,
                branches: None,
                delete_folder: None,
            })
            .unwrap();
        let EventReaction::BeginDeleteSessionView(view) = begun else {
            panic!("the delete answers at once");
        };
        let BeginDeleteSessionOutcome::Checking { busy } = view.outcome else {
            panic!(
                "a worktree delete looks for a mount first: {:?}",
                view.outcome
            );
        };
        assert_eq!(busy.tone, StatusTone::Busy);
        assert!(agent_still_runs(&mut engine));

        let EventReaction::Multi(carried_on) =
            crate::engine::test_support::finish_mount_check(&mut engine)
        else {
            panic!("the look settles its busy and carries the delete on");
        };
        assert!(matches!(
            carried_on.as_slice(),
            [
                EventReaction::ClearStatus(_),
                EventReaction::BeginDeleteSessionView(view)
            ] if matches!(view.outcome, BeginDeleteSessionOutcome::AsyncStarted { .. })
        ));
        assert!(engine.providers.is_empty(), "the agent's tab was ended");
        assert!(engine.companion_terminals.is_empty());
    }

    /// Deleting a project whose agent's worktree is refused for a mount ends no
    /// agent's programs and keeps the project and its agents as they were.
    #[test]
    fn a_project_delete_refused_for_a_mount_leaves_its_agents_running() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        std::fs::create_dir_all(worktree.join("deep/mnt")).unwrap();
        running_in(&mut engine, &worktree);
        let _mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
            })
            .unwrap();
        assert!(
            agent_still_runs(&mut engine),
            "nothing is ended while the worktrees are looked at"
        );
        let said = pump_for_a_refusal(&mut engine);
        assert!(
            said.iter().any(|status| status.tone == StatusTone::Error
                && status
                    .message
                    .contains("another filesystem is mounted inside it")),
            "{said:?}"
        );
        assert!(agent_still_runs(&mut engine));
        assert_eq!(engine.projects.len(), 1, "the project is still listed");
        assert!(!engine.project_is_being_deleted("p1"));
    }

    /// The deferred removal's last-moment occupancy check counts an agent being
    /// created on the worktree, not only agents already listed.
    #[test]
    fn a_deferred_removal_keeps_a_worktree_an_agent_is_being_created_on() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        engine
            .worktree_ops()
            .hold_as(
                HoldOwner::CreateOp("op-1".into()),
                &worktree,
                WorktreeOpKind::CreateAgent,
            )
            .unwrap();
        engine.dispatch_deferred_worktree_removal(crate::engine::DeferredWorktreeRemoval {
            session_id: "s-agent".into(),
            project_path: engine.projects[0].path.clone(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, None),
            managed,
            busy_message: "Removing\u{2026}".to_string().into(),
            processes: crate::engine::RemovalProcesses::none(),
        });
        let done = pump_until(&mut engine, is_completion);
        let EventReaction::WorktreeRemoveFailed { message, .. } = done else {
            panic!("a kept worktree answers the delete's spinner");
        };
        assert!(message.contains("being created"), "{message}");
        assert!(worktree.exists());
    }

    /// A project delete removes its records at once, under one keyed busy, and
    /// each worktree through the deferred removal: a worktree with a pull in
    /// flight waits for it rather than being removed under it on the engine
    /// thread. One final, on the busy's key, ends it.
    #[test]
    fn a_project_delete_waits_for_each_worktree_and_reports_once() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one", "two"]);
        let pull = InFlightKey::Pull(worktrees[0].to_string_lossy().into_owned());
        engine.mark_in_flight(pull.clone());
        engine
            .hold_path_for_in_flight(&pull, &worktrees[0], WorktreeOpKind::Pull)
            .unwrap();

        let reaction = engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        let started = statuses(&reaction);
        assert_eq!(started.len(), 1, "one status, the cascade's busy");
        assert_eq!(started[0].tone, StatusTone::Busy);
        let key = started[0].key.clone().expect("the busy is keyed");
        crate::engine::test_support::finish_mount_check(&mut engine);
        assert!(engine.projects.is_empty() && engine.sessions.is_empty());
        assert!(
            worktrees[0].exists(),
            "the held worktree waits for its pull"
        );

        // The free one goes on its own without a final of its own, and the
        // held one says, on the cascade's own spinner, what it waits for. The
        // two workers run side by side, so either can report first.
        let mut seen_waiting = false;
        let mut seen_completion = false;
        while !(seen_waiting && seen_completion) {
            let reaction = pump_until(&mut engine, |event| {
                let hit = is_waiting(event) || is_completion(event);
                if is_waiting(event) {
                    seen_waiting = true;
                }
                if is_completion(event) {
                    seen_completion = true;
                }
                hit
            });
            for status in statuses(&reaction) {
                assert_eq!(status.key.as_deref(), Some(key.as_str()));
                assert_eq!(status.tone, StatusTone::Busy, "{}", status.message);
                assert!(
                    status.message.contains("waiting for a pull"),
                    "{}",
                    status.message
                );
            }
        }
        assert!(!worktrees[1].exists());
        assert!(worktrees[0].exists());

        engine.clear_in_flight(&pull);
        let last = pump_until(&mut engine, is_completion);
        let finals = statuses(&last);
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].key.as_deref(), Some(key.as_str()));
        assert_eq!(finals[0].tone, StatusTone::Info, "{}", finals[0].message);
        assert!(!worktrees[0].exists());
        assert!(!branch_exists(&repo, "one") && !branch_exists(&repo, "two"));
    }

    /// A worktree that cannot be removed is named in the cascade's one final,
    /// with git's reason, and the other worktrees still go.
    #[test]
    fn a_project_delete_names_each_worktree_it_could_not_remove() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one", "two"]);
        // A locked worktree refuses a single `--force` removal.
        git(&repo, &["worktree", "lock", worktrees[1].to_str().unwrap()]);

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        pump_until(&mut engine, is_completion);
        let last = pump_until(&mut engine, is_completion);
        let finals = statuses(&last);
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].tone, StatusTone::Warning);
        assert!(finals[0].sticky, "a folder was left behind for the user");
        assert!(finals[0].message.contains("two"), "{}", finals[0].message);
        assert!(
            finals[0].message.contains("locked"),
            "{}",
            finals[0].message
        );
        assert!(!worktrees[0].exists());
        assert!(worktrees[1].exists());
    }

    /// A live agent's worktree is not removed while its process is in its grace
    /// period; the cascade goes through the same deferred path a delete takes.
    #[test]
    fn a_project_delete_lets_a_running_agent_exit_before_removing_its_worktree() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let tab = engine.sessions[0].slot_tab_id().to_owned();
        let client = crate::pty::PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "trap '' TERM; sleep 30".to_string()],
            &worktrees[0],
            24,
            80,
            100,
            &[],
        )
        .expect("spawn");
        engine.providers.insert(tab, client);

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        crate::engine::test_support::finish_mount_check(&mut engine);
        assert_eq!(
            engine.terminating_ptys.len(),
            1,
            "the agent was asked to stop"
        );
        assert!(worktrees[0].exists(), "and its worktree waits for it");
    }

    /// The two looks for a mount still running — the agent's own, and its
    /// project's — each as the worker answered it.
    fn both_mount_checks(engine: &mut Engine) -> (WorkerEvent, WorkerEvent) {
        use crate::engine::mount_check::MountCheckSubject;
        let mut agent = None;
        let mut project = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while agent.is_none() || project.is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "a look for a mount never answered"
            );
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
                continue;
            };
            if matches!(
                &event,
                WorkerEvent::WorktreeMountsChecked {
                    subject: MountCheckSubject::Agent(_),
                    ..
                }
            ) && agent.is_none()
            {
                agent = Some(event);
            } else if matches!(
                &event,
                WorkerEvent::WorktreeMountsChecked {
                    subject: MountCheckSubject::Project(_),
                    ..
                }
            ) && project.is_none()
            {
                project = Some(event);
            } else {
                let _ = engine.process_worker_event(event);
            }
        }
        (agent.unwrap(), project.unwrap())
    }

    /// Every status key these reactions clear.
    fn cleared_keys(reactions: &[EventReaction]) -> Vec<String> {
        let mut keys = Vec::new();
        for reaction in reactions {
            match reaction {
                EventReaction::ClearStatus(key) => keys.push(key.clone()),
                EventReaction::Multi(all) => keys.extend(cleared_keys(all)),
                _ => {}
            }
        }
        keys
    }

    /// Drive the reaper and the removals until the project's deletion has
    /// reported and nothing it asked to stop is left, answering the statuses the
    /// deletion said on the way.
    fn wait_until_nothing_runs(engine: &mut Engine) -> Vec<StatusUpdate> {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut said = Vec::new();
        loop {
            for removal in engine.reap_terminating_ptys().removals {
                let _ = engine.dispatch_deferred_worktree_removal(removal);
            }
            if engine.terminating_ptys.is_empty()
                && engine.pending_group_removals.is_empty()
                && !engine.project_is_being_deleted("p1")
            {
                return said;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the deletion never finished"
            );
            if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
                said.extend(statuses(&engine.process_worker_event(event)));
            }
        }
    }

    /// A project removed while the delete of one of its agents is still looking
    /// for a mount ends that agent too, whichever of the two looks answers
    /// first: its tab, its terminal and its worktree go, and its own look
    /// settles instead of leaving a status behind.
    #[expect(
        clippy::too_many_lines,
        reason = "one body drives both orders the two looks can answer in, each with the agent's live programs"
    )]
    #[test]
    fn a_project_removed_while_an_agent_looks_for_a_mount_leaves_nothing_running() {
        for the_agent_looks_first in [true, false] {
            let (mut engine, tmp) = test_engine();
            let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
            let pids = running_in(&mut engine, &worktrees[0]);
            // A startup command is another program dux started for the agent.
            let session = engine.sessions[0].clone();
            let startup = crate::startup::StartupCommandRun {
                project: engine.projects[0].clone(),
                worktree: session.workspace.project_worktree().unwrap().into(),
                session,
                command: "sleep 30".to_string(),
                terminal: crate::config::StartupCommandTerminalConfig {
                    command: "sh".to_string(),
                    args: vec!["-c".to_string()],
                },
                env: Vec::new(),
            };
            let paths = engine.paths.clone();
            let registry = engine.process_registry.clone();
            let run = std::thread::spawn(move || {
                crate::startup::run_startup_command(&paths, startup, &registry)
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while engine
                .process_registry
                .startup_session_of("s-agent")
                .is_none()
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the startup command never started"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            let begun = engine
                .apply(Command::BeginDeleteSession {
                    session_id: "s-agent".to_string(),
                    delete_worktree: true,
                    delete_branch: None,
                    branches: None,
                    delete_folder: None,
                })
                .unwrap();
            let EventReaction::BeginDeleteSessionView(view) = begun else {
                panic!("the delete answers at once");
            };
            let BeginDeleteSessionOutcome::Checking { busy } = view.outcome else {
                panic!(
                    "a worktree delete looks for a mount first: {:?}",
                    view.outcome
                );
            };
            let look_key = busy.key.clone().expect("the busy is keyed");

            engine
                .apply(Command::DeleteProject {
                    project_id: "p1".to_string(),
                    project_name: "p1-name".to_string(),
                })
                .unwrap();

            let (agent_look, project_look) = both_mount_checks(&mut engine);
            let looks = if the_agent_looks_first {
                [agent_look, project_look]
            } else {
                [project_look, agent_look]
            };
            let said: Vec<EventReaction> = looks
                .into_iter()
                .map(|event| engine.process_worker_event(event))
                .collect();
            let reported = wait_until_nothing_runs(&mut engine);

            assert!(
                cleared_keys(&said).contains(&look_key),
                "the agent's look left the status {look_key} behind: {said:?}"
            );
            assert!(
                !engine.delete_is_looking_for_a_mount("s-agent"),
                "the agent's look is still pending"
            );
            let stopped = std::time::Instant::now() + Duration::from_secs(10);
            while engine.process_registry.startup_running("s-agent") {
                assert!(
                    std::time::Instant::now() < stopped,
                    "the agent's startup command still runs"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = run.join();
            assert!(engine.providers.is_empty(), "a tab of the agent still runs");
            assert!(
                engine.companion_terminals.is_empty(),
                "a terminal of the agent still runs"
            );
            assert!(
                engine.sessions.is_empty() && engine.projects.is_empty(),
                "the agent or its project is still listed"
            );
            assert!(
                engine.terminating_ptys.is_empty() && engine.pending_group_removals.is_empty(),
                "a program of the agent is still ending"
            );
            assert!(
                reported
                    .iter()
                    .all(|status| status.tone != StatusTone::Error && !status.sticky),
                "the deletion did not report that it went through: {reported:?}"
            );
            assert!(
                !worktrees[0].exists(),
                "its worktree is still on disk (the agent's look first: {the_agent_looks_first}; \
                 the deletion said {reported:?})"
            );
            for pid in pids {
                assert!(
                    !crate::file_drop::process_can_answer(pid),
                    "a program of the agent (pid {pid}) still runs"
                );
            }
        }
    }

    /// A project removed while one of its agents' worktree removal is already
    /// running goes ahead and reports its own success at once, and that removal
    /// finishes as the delete it was asked to be, naming its worktree removed.
    #[test]
    fn a_project_delete_past_a_running_agent_removal_reports_its_own_way() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        running_in(&mut engine, &worktrees[0]);
        // The agent's own delete ends its look, so its removal is next.
        engine
            .apply(Command::BeginDeleteSession {
                session_id: "s-agent".to_string(),
                delete_worktree: true,
                delete_branch: None,
                branches: None,
                delete_folder: None,
            })
            .unwrap();
        let _ = crate::engine::test_support::finish_mount_check(&mut engine);
        // Its removal starts now, behind the processes it ended, and is running.
        for group in std::mem::take(&mut engine.pending_group_removals) {
            let _ = engine.dispatch_deferred_worktree_removal(group.removal);
        }
        assert!(engine.pending_deletions.contains("s-agent"));

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
            })
            .unwrap();
        // The project reports its own success rather than waiting for the
        // removal already running.
        let said = statuses(&crate::engine::test_support::finish_mount_check(
            &mut engine,
        ));
        assert!(
            said.iter().any(|status| status.tone == StatusTone::Info
                && status.message.contains("and its agent")),
            "the project reported its own success: {said:?}"
        );
        // That removal is left running, and finishes reporting as its own delete.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let done = loop {
            for removal in engine.reap_terminating_ptys().removals {
                let _ = engine.dispatch_deferred_worktree_removal(removal);
            }
            match engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => {
                    let hit = is_completion(&event);
                    let reaction = engine.process_worker_event(event);
                    if hit {
                        break reaction;
                    }
                }
                Err(_) => assert!(
                    std::time::Instant::now() < deadline,
                    "the removal never finished"
                ),
            }
        };
        assert!(
            matches!(done, EventReaction::WorktreeRemoveSucceeded { .. }),
            "the removal reported as its own delete: {done:?}"
        );
        assert!(!engine.pending_deletions.contains("s-agent"));
        assert!(!worktrees[0].exists(), "its worktree was not removed");
        assert!(!branch_exists(&repo, "agent"), "its branch was not removed");
    }

    /// A client following the delete of an agent whose look its project's removal
    /// settles follows the project's deletion instead, so its record ends with
    /// the removal rather than waiting on a look nothing answers.
    #[test]
    fn a_followed_agent_delete_ends_when_its_project_removal_settles_its_look() {
        let (mut engine, tmp) = test_engine();
        let (_repo, _worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        // The removal starts with no client following it, so nothing it holds
        // refuses the agent's delete the client asks for next.
        engine
            .apply(Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
            })
            .expect("the project's removal starts");
        let followed = engine
            .apply_wire_operation(
                crate::wire::WireCommand::DeleteSession {
                    branches: None,
                    session_id: "s-agent".to_string(),
                    delete_worktree: true,
                    delete_branch: Some(true),
                    delete_folder: None,
                },
                crate::operations::OperationKind::AgentDelete,
            )
            .expect("the delete dispatches");
        let followed_key = followed.operation_id.expect("the client's record is keyed");
        let (agent_look, project_look) = both_mount_checks(&mut engine);
        // The project's look settles the agent's look before its own answer
        // arrives: the delete the client follows never answers on its own.
        let _ = engine.process_worker_event(project_look);
        let _ = engine.process_worker_event(agent_look);
        let said = wait_until_nothing_runs(&mut engine);
        // A surface ends the records waiting on a keyed final as it lands.
        for status in &said {
            if status.tone != StatusTone::Busy
                && let Some(key) = &status.key
            {
                engine.operations.finish_by_key(
                    key,
                    status.tone,
                    &status.message,
                    status.segments.as_deref(),
                    std::time::Instant::now(),
                );
            }
        }

        let view = engine
            .operations
            .view(&followed_key, std::time::Instant::now())
            .expect("the client's record is held");
        assert_ne!(
            view.state,
            crate::operations::OperationState::Running,
            "the followed delete never ends: {view:?}"
        );
        assert!(
            view.message.contains("and its agent"),
            "the agent went with its project: {view:?}"
        );
    }

    /// A project delete while an agent is being created in it waits for that
    /// create, then takes the new agent with the rest.
    #[test]
    fn a_project_delete_waits_for_an_agent_being_created_in_it() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["old", "new"]);
        // `s-new` is the agent being created: not listed yet.
        let created = engine.sessions.pop().unwrap();
        engine.note_create_started("op-1", Some("p1"), None);
        engine.mark_in_flight(InFlightKey::CreateAgent);

        let reaction = engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        let busy = statuses(&reaction);
        assert!(
            busy[0].message.contains("being created"),
            "{}",
            busy[0].message
        );
        // A client follows the deletion under its key.
        let key = busy[0].key.clone().expect("a keyed busy");
        engine.operations.open(
            &key,
            crate::operations::OperationKind::ProjectRemove,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        assert_eq!(
            engine.projects.len(),
            1,
            "nothing goes while the create runs"
        );
        assert!(worktrees[0].exists());

        // The create lands, the way its launch-ready does.
        engine.clear_in_flight(&InFlightKey::CreateAgent);
        engine.sessions.insert(0, created);
        engine.note_create_finished("op-1");
        pump_until(&mut engine, |event| {
            matches!(event, WorkerEvent::ProjectDeletionContinue { .. })
        });
        crate::engine::test_support::finish_mount_check(&mut engine);
        assert!(engine.projects.is_empty() && engine.sessions.is_empty());
        let mut removed = engine
            .operations
            .view(&key, std::time::Instant::now())
            .unwrap()
            .removed;
        removed.sort();
        assert_eq!(removed, vec!["p1", "s-new", "s-old"]);
        pump_until(&mut engine, is_completion);
        pump_until(&mut engine, is_completion);
        assert!(!worktrees[0].exists() && !worktrees[1].exists());
    }

    /// No new agent is created in a project being deleted.
    #[test]
    fn no_agent_is_created_in_a_project_being_deleted() {
        let (mut engine, tmp) = test_engine();
        world(&mut engine, tmp.path(), &[]);
        engine.note_create_started("op-1", Some("p1"), None);
        engine.mark_in_flight(InFlightKey::CreateAgent);
        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        engine.clear_in_flight(&InFlightKey::CreateAgent);
        let project = engine.projects[0].clone();
        let reaction = engine
            .apply(Command::DispatchCreateAgentRequest {
                request: Box::new(crate::worker::CreateAgentRequest::NewProject {
                    project,
                    custom_name: Some("x".into()),
                    use_existing_branch: false,
                    pull_before_create: false,
                    copy_uncommitted_changes: false,
                    cloned: None,
                }),
                busy_message: "Creating\u{2026}".to_string().into(),
                term_size: (80, 24),
            })
            .unwrap();
        let refused = statuses(&reaction);
        assert_eq!(refused[0].tone, StatusTone::Error);
        assert!(refused[0].message.contains("is being deleted"));
    }

    /// The final of a create whose session row cannot be saved, for an agent
    /// whose branch came about as `provenance` and whose working copy is
    /// `worktree`, with that working copy's folder.
    fn unsaved_create_final(
        provenance: crate::model::BranchProvenance,
        worktree: crate::agent_job::WorktreeOwnership,
    ) -> (StatusUpdate, String) {
        unsaved_create_final_of(provenance, worktree, |_, _| None)
    }

    /// [`unsaved_create_final`] for the session `adjust` makes of the create's
    /// own, in the world's repository; the folder it names, when it names one.
    fn unsaved_create_final_of(
        provenance: crate::model::BranchProvenance,
        worktree: crate::agent_job::WorktreeOwnership,
        adjust: impl FnOnce(&mut crate::model::AgentSession, &Path) -> Option<PathBuf>,
    ) -> (StatusUpdate, String) {
        let (mut engine, tmp) = test_engine();
        let (repo, mut worktrees) = world(&mut engine, tmp.path(), &["unsaved"]);
        let mut session = engine.sessions.pop().unwrap();
        if let Some(managed) = session.workspace.as_managed_mut() {
            managed.branch_provenance = provenance;
        }
        if let Some(folder) = adjust(&mut session, &repo) {
            worktrees[0] = folder;
        }
        engine
            .session_store
            .break_sessions_table_for_test()
            .unwrap();
        let op = crate::engine::status_op("Creating\u{2026}").resolve_in_handler(
            |o: &crate::engine::CreateLaunchOutcome| {
                crate::engine::command::create_launch_final(o, None)
            },
        );
        let op_id = op.id().to_string();
        let _ = engine.begin_status_op(&op);
        engine.pending_create_ops.insert(op_id.clone(), op);
        let client =
            crate::pty::PtyClient::spawn_with_env("cat", &[], &worktrees[0], 24, 80, 100, &[])
                .unwrap();
        let tab = session.slot_tab_id().to_owned();
        let (_outcome, final_status) =
            engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
                spawn_ticket: None,
                held_back: None,
                request: crate::worker::AgentLaunchRequest {
                    tab_id: tab,
                    provider: session.provider.clone(),
                    replaced_missing_provider: None,
                    session,
                    provider_config: crate::config::ProviderCommandConfig::default(),
                    env: Vec::new(),
                    project_env: None,
                    identity: crate::term_identity::TerminalIdentity::default(),
                    agent_environment: crate::agent_environment::AgentEnvironment::default(),
                    resume: false,
                    plan: crate::worker::LaunchPlan::as_today(
                        crate::model::ConversationStart::Fresh,
                    ),
                    pty_size: (24, 80),
                    scrollback_lines: 100,
                    kind: crate::worker::AgentLaunchKind::Create {
                        birth_identity: None,
                        status_message: StatusText::default(),
                        status_warns: false,
                        status_notes: None,
                        pull_request_pin: None,
                        repo_path: repo.to_string_lossy().into_owned(),
                        owns_worktree: worktree
                            == crate::agent_job::WorktreeOwnership::CreatedByThisJob,
                        startup_result: None,
                        status_op_id: op_id,
                    },
                    wants_fullscreen: false,
                    status_quiet: crate::statusline::QuietSurfaces::LOUD,
                },
                client,
            });
        let EventReaction::Status(status) =
            final_status.expect("the create's final").into_reaction()
        else {
            panic!("the final is a message");
        };
        assert_eq!(status.tone, StatusTone::Error);
        (status, crate::home_path::shorten_home(&worktrees[0]))
    }

    /// A create whose session row cannot be saved names the working copy and
    /// branch it made, since no agent names them any more.
    #[test]
    fn a_create_that_cannot_be_saved_names_what_it_made() {
        let (status, folder) = unsaved_create_final(
            crate::model::BranchProvenance::CreatedByDux,
            crate::agent_job::WorktreeOwnership::CreatedByThisJob,
        );
        assert!(status.message.contains(&folder), "{status:?}");
        assert!(status.message.contains("branch \"unsaved\""), "{status:?}");
    }

    /// On a branch that already existed, only the working copy is dux's.
    #[test]
    fn a_create_that_cannot_be_saved_does_not_claim_an_existing_branch() {
        let (status, folder) = unsaved_create_final(
            crate::model::BranchProvenance::AttachedExisting,
            crate::agent_job::WorktreeOwnership::CreatedByThisJob,
        );
        assert!(status.message.contains(&folder), "{status:?}");
        assert!(!status.message.contains("branch"), "{status:?}");
    }

    /// A create of an agent in a worktree the person made that cannot be saved
    /// says that worktree was left as it was.
    #[test]
    fn a_create_in_the_persons_worktree_that_cannot_be_saved_says_it_was_left_as_it_was() {
        let (status, folder) = unsaved_create_final_of(
            crate::model::BranchProvenance::Adopted,
            crate::agent_job::WorktreeOwnership::Preexisting,
            |session, repo| {
                let mine = repo.parent().unwrap().join("elsewhere").join("mine");
                add_persons_worktree(repo, &mine, "mine");
                session.workspace =
                    crate::model::AgentWorkspace::External(crate::model::ExternalWorkspace {
                        project_id: "p1".to_string(),
                        project_path: Some(repo.to_string_lossy().into_owned()),
                        source_branch: "main".to_string(),
                        branch_name: "mine".to_string(),
                        initial_branch: "mine".to_string(),
                        worktree_path: mine.to_string_lossy().into_owned(),
                    });
                Some(mine)
            },
        );
        assert!(
            status
                .message
                .ends_with(&format!(" Your worktree {folder} was left as it was.")),
            "{status:?}"
        );
        assert!(!status.message.contains("left on disk"), "{status:?}");
    }

    /// An adopted working copy and its branch were both there before.
    #[test]
    fn a_create_that_cannot_be_saved_does_not_claim_an_adopted_worktree() {
        let (status, folder) = unsaved_create_final(
            crate::model::BranchProvenance::Adopted,
            crate::agent_job::WorktreeOwnership::Preexisting,
        );
        assert!(!status.message.contains(&folder), "{status:?}");
        assert!(!status.message.contains("left on disk"), "{status:?}");
    }

    /// A create that outlasted the wait lands for a project that is gone:
    /// nothing is committed, the process is stopped, and the worktree this
    /// launch made goes with the branch dux minted, once the process has exited.
    #[test]
    fn a_launch_for_a_deleted_project_is_stopped_and_its_worktree_taken_back() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["late"]);
        let session = engine.sessions.pop().unwrap();
        engine.projects.clear();
        let client =
            crate::pty::PtyClient::spawn_with_env("cat", &[], &worktrees[0], 24, 80, 100, &[])
                .unwrap();
        let tab = session.slot_tab_id().to_owned();
        let (outcome, final_status) =
            engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
                spawn_ticket: None,
                held_back: None,
                request: crate::worker::AgentLaunchRequest {
                    tab_id: tab,
                    provider: session.provider.clone(),
                    replaced_missing_provider: None,
                    session,
                    provider_config: crate::config::ProviderCommandConfig::default(),
                    env: Vec::new(),
                    project_env: None,
                    identity: crate::term_identity::TerminalIdentity::default(),
                    agent_environment: crate::agent_environment::AgentEnvironment::default(),
                    resume: false,
                    plan: crate::worker::LaunchPlan::as_today(
                        crate::model::ConversationStart::Fresh,
                    ),
                    pty_size: (24, 80),
                    scrollback_lines: 100,
                    kind: crate::worker::AgentLaunchKind::Create {
                        birth_identity: None,
                        status_message: StatusText::default(),
                        status_warns: false,
                        status_notes: None,
                        pull_request_pin: None,
                        repo_path: repo.to_string_lossy().into_owned(),
                        owns_worktree: true,
                        startup_result: None,
                        status_op_id: "op-late".into(),
                    },
                    wants_fullscreen: false,
                    status_quiet: crate::statusline::QuietSurfaces::LOUD,
                },
                client,
            });
        assert!(matches!(
            outcome.view,
            crate::engine::AgentLaunchReadyView::CreatePersistFailed { .. }
        ));
        assert!(final_status.is_none(), "no op was stashed for this create");
        assert!(engine.sessions.is_empty(), "nothing is committed");
        assert!(engine.providers.is_empty());
        assert_eq!(
            engine.terminating_ptys.len(),
            1,
            "the process was asked to stop"
        );
        assert!(worktrees[0].exists(), "not before the process has exited");

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut removals = Vec::new();
        while removals.is_empty() && std::time::Instant::now() < deadline {
            removals = engine.reap_terminating_ptys().removals;
            std::thread::sleep(Duration::from_millis(50));
        }
        for removal in removals {
            engine.dispatch_deferred_worktree_removal(removal);
        }
        let done = pump_until(&mut engine, is_completion);
        assert!(matches!(
            done,
            EventReaction::WorktreeRemoveSucceeded {
                branches: RemovedBranches::Outcomes(_),
                ..
            }
        ));
        assert!(!worktrees[0].exists());
        assert!(!branch_exists(&repo, "late"));
    }

    /// An agent in a worktree the person made, inside dux's own worktree
    /// folder, that finishes launching after its project was deleted is
    /// stopped, and the worktree, its files, its registration and its branch
    /// stay, even when the launch claims the create made the worktree.
    #[test]
    fn a_launch_for_a_deleted_project_leaves_the_persons_worktree_untouched() {
        for owns_worktree in [true, false] {
            let (mut engine, tmp) = test_engine();
            let (repo, _) = world(&mut engine, tmp.path(), &[]);
            let mine = tmp.path().join("worktrees").join("p1-name").join("mine");
            persons_worktree(&mut engine, &repo, &mine, "mine", "x1");
            let session = engine.sessions.pop().unwrap();
            engine.projects.clear();
            let client =
                crate::pty::PtyClient::spawn_with_env("cat", &[], &mine, 24, 80, 100, &[]).unwrap();
            let (outcome, _) =
                engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
                    spawn_ticket: None,
                    held_back: None,
                    request: crate::worker::AgentLaunchRequest {
                        tab_id: session.slot_tab_id().to_owned(),
                        provider: session.provider.clone(),
                        replaced_missing_provider: None,
                        session,
                        provider_config: crate::config::ProviderCommandConfig::default(),
                        env: Vec::new(),
                        project_env: None,
                        identity: crate::term_identity::TerminalIdentity::default(),
                        agent_environment: crate::agent_environment::AgentEnvironment::default(),
                        resume: false,
                        plan: crate::worker::LaunchPlan::as_today(
                            crate::model::ConversationStart::Fresh,
                        ),
                        pty_size: (24, 80),
                        scrollback_lines: 100,
                        kind: crate::worker::AgentLaunchKind::Create {
                            birth_identity: None,
                            status_message: StatusText::default(),
                            status_warns: false,
                            status_notes: None,
                            pull_request_pin: None,
                            repo_path: repo.to_string_lossy().into_owned(),
                            owns_worktree,
                            startup_result: None,
                            status_op_id: "op-late".into(),
                        },
                        wants_fullscreen: false,
                        status_quiet: crate::statusline::QuietSurfaces::LOUD,
                    },
                    client,
                });
            let crate::engine::AgentLaunchReadyView::CreatePersistFailed { error } = outcome.view
            else {
                panic!("the create is not committed");
            };
            assert_eq!(
                error,
                format!(
                    "Agent \"x1-title\" finished starting after its project was deleted, so dux \
                     stopped it. Your worktree {} was left as it was.",
                    crate::home_path::shorten_home(&mine)
                ),
                "owns_worktree={owns_worktree}"
            );
            assert_eq!(
                engine.terminating_ptys.len(),
                1,
                "the agent was asked to stop"
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while !engine.terminating_ptys.is_empty() && std::time::Instant::now() < deadline {
                let reaped = engine.reap_terminating_ptys();
                assert!(reaped.removals.is_empty(), "owns_worktree={owns_worktree}");
                std::thread::sleep(Duration::from_millis(50));
            }
            while let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(300)) {
                assert!(!is_completion(&event), "owns_worktree={owns_worktree}");
                let _ = engine.process_worker_event(event);
            }
            assert_persons_worktree_untouched(&repo, &mine, "mine");
        }
    }

    /// A worktree whose agent was just deleted is listed as being removed and
    /// cannot be removed a second time from the manager.
    #[test]
    fn the_manager_shows_a_pending_removal_and_refuses_a_second_one() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        // The agent's delete began: its record is gone, its removal pending.
        let _claim = engine.worktree_ops().announce_removal(&worktree);
        engine.sessions.clear();

        let project = engine.projects[0].clone();
        let listed = crate::worktree_manager::list_manageable_worktrees(
            &project,
            &engine.paths,
            &engine.sessions,
            engine.worktree_ops(),
        )
        .unwrap();
        assert!(listed[0].being_removed && !listed[0].is_removable());

        let admission = engine
            .admit_manager_removal(
                "p1",
                &listed[0].path,
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Delete,
                ),
            )
            .unwrap();
        assert!(matches!(
            admission,
            crate::worktree_manager::RemovalAdmission::Refused(
                crate::worktree_manager::RemovalOutcome::BeingRemoved
            )
        ));
        assert!(worktree.exists());
    }

    /// A worktree dux made under its project's former name, after a rename, is removed from
    /// the manager: the admission takes any path in dux's worktree folder, and the worker's
    /// listing and records decide.
    #[test]
    fn the_manager_removes_a_worktree_dux_made_under_a_former_project_name() {
        let (mut engine, tmp) = test_engine();
        let (repo, _) = world(&mut engine, tmp.path(), &[]);
        let former = crate::test_git::add_dux_worktree(
            &repo,
            "former",
            &tmp.path().join("worktrees").join("old-name").join("former"),
            &engine.paths.sessions_db_path,
            "p1",
        );

        let admission = engine
            .admit_manager_removal(
                "p1",
                &former,
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Keep,
                ),
            )
            .unwrap();
        let crate::worktree_manager::RemovalAdmission::Admitted(ticket) = admission else {
            panic!("admitted, got {admission:?}");
        };
        let outcome = ticket.run();
        assert!(
            matches!(
                outcome,
                Ok(crate::worktree_manager::RemovalOutcome::Removed { .. })
            ),
            "{outcome:?}"
        );
        assert!(!former.exists());
    }

    /// Whether a worktree is attached is judged at the moment of removal, from
    /// live state: an agent being created on the worktree counts, though no
    /// snapshot of the sessions lists it yet.
    #[test]
    fn the_manager_refuses_a_worktree_an_agent_is_being_created_on() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["free"]);
        engine.sessions.clear();
        engine
            .worktree_ops()
            .hold_as(
                HoldOwner::CreateOp("op-1".into()),
                &worktrees[0],
                WorktreeOpKind::CreateAgent,
            )
            .unwrap();
        let admission = engine
            .admit_manager_removal(
                "p1",
                &worktrees[0],
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Delete,
                ),
            )
            .unwrap();
        assert!(matches!(
            admission,
            crate::worktree_manager::RemovalAdmission::Refused(
                crate::worktree_manager::RemovalOutcome::Attached
            )
        ));
    }

    /// An admitted manager removal waits for the operations running in the
    /// worktree, and refuses new ones from the moment it has claimed the folder
    /// (on the worker, after git's listing confirmed it).
    #[test]
    fn a_manager_removal_waits_for_work_in_the_worktree() {
        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["free"]);
        engine.sessions.clear();
        let guard = engine
            .worktree_ops()
            .hold(&worktrees[0], WorktreeOpKind::Push)
            .unwrap();
        let crate::worktree_manager::RemovalAdmission::Admitted(ticket) = engine
            .admit_manager_removal(
                "p1",
                &worktrees[0],
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Keep,
                ),
            )
            .unwrap()
        else {
            panic!("a free worktree is admitted");
        };
        assert_eq!(ticket.waiting_for().as_deref(), Some("a push"));
        // Nothing is claimed at admission: the claim is taken on the worker,
        // once git's listing has confirmed the path.
        assert!(!engine.worktree_ops().is_being_removed(&worktrees[0]));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(ticket.run()).unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(
            engine
                .worktree_ops()
                .hold(&worktrees[0], WorktreeOpKind::EditorWrite)
                .is_err(),
            "nothing new starts once the removal has claimed the folder"
        );
        assert!(worktrees[0].exists());
        drop(guard);
        let outcome = rx.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
        assert!(matches!(
            outcome,
            crate::worktree_manager::RemovalOutcome::Removed { .. }
        ));
        assert!(!worktrees[0].exists());
    }

    /// The project's drive dies while the person removes a worktree in the
    /// manager and git waits on it: the removal ends saying so, and once the
    /// drive answers, the surfaces hear how the removal ended.
    #[test]
    fn a_manager_removal_whose_drive_dies_ends_and_says_later_how() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["free"]);
        engine.sessions.clear();
        let crate::worktree_manager::RemovalAdmission::Admitted(ticket) = engine
            .admit_manager_removal(
                "p1",
                &worktrees[0],
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Keep,
                ),
            )
            .unwrap()
        else {
            panic!("a free worktree is admitted");
        };
        let hangs = crate::folder_wait::GitHangs::at(&repo);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(ticket.run()).unwrap());
        assert!(
            rx.recv_timeout(Duration::from_millis(600)).is_err(),
            "git hangs"
        );
        let silenced = crate::folder_wait::silence(&repo);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while crate::folder_wait::looks_waiting_at(&repo) == 0 {
            assert!(std::time::Instant::now() < deadline, "nothing looked again");
            std::thread::sleep(Duration::from_millis(20));
        }
        silenced.pass_the_wait();
        let ended = rx.recv_timeout(Duration::from_secs(10)).expect("it ended");
        let Err(crate::worktree_manager::RemovalError::InTheWay(said)) = ended else {
            panic!("{ended:?}");
        };
        let said = said.plain();
        assert!(said.contains("stopped answering"), "{said}");
        assert!(said.contains("says here how"), "{said}");
        drop(silenced);
        drop(hangs);
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "how it ended was never said"
            );
            if let Ok(crate::worker::WorkerEvent::PollerStatus(status)) =
                engine.worker_rx.recv_timeout(Duration::from_millis(50))
                && status.message.contains("free")
            {
                break;
            }
        }
    }

    /// A worktree the person added by hand at `at` on its own `branch`, with
    /// work in it, and agent `id` of project `p1` running in it.
    fn persons_worktree(engine: &mut Engine, repo: &Path, at: &Path, branch: &str, id: &str) {
        add_persons_worktree(repo, at, branch);
        let mut session = sample_session(id, "p1", branch);
        session.workspace =
            crate::model::AgentWorkspace::External(crate::model::ExternalWorkspace {
                project_id: "p1".to_string(),
                project_path: Some(repo.to_string_lossy().into_owned()),
                source_branch: "main".to_string(),
                branch_name: branch.to_string(),
                initial_branch: branch.to_string(),
                worktree_path: at.to_string_lossy().into_owned(),
            });
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
    }

    /// The person's worktree at `at`: its folder, its files, its registration
    /// with git and its branch are all still there.
    fn assert_persons_worktree_untouched(repo: &Path, at: &Path, branch: &str) {
        assert_eq!(
            std::fs::read_to_string(at.join("notes.txt"))
                .ok()
                .as_deref(),
            Some("my own work\n"),
            "the uncommitted file in {}",
            at.display()
        );
        assert!(at.join("f.txt").is_file(), "the committed file");
        let listed = crate::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "worktree",
                "list",
                "--porcelain",
            ])
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        let at = std::fs::canonicalize(at).unwrap();
        assert!(
            listed
                .lines()
                .any(|line| line == format!("worktree {}", at.display())),
            "git no longer lists {}:\n{listed}",
            at.display()
        );
        assert!(branch_exists(repo, branch), "the branch {branch}");
    }

    /// A project deleted with its worktrees while it holds an agent in a
    /// worktree the person made: that agent's program is asked to stop the
    /// way a delete asks, its record goes from memory and the store, its
    /// worktree and branch stay, and the one final says how many worktrees
    /// went and which of the person's own stayed.
    #[test]
    fn a_project_delete_ends_an_agent_in_the_persons_worktree_and_keeps_its_worktree() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let mine = tmp.path().join("elsewhere").join("mine");
        persons_worktree(&mut engine, &repo, &mine, "mine", "x1");
        let tab = engine.sessions[1].slot_tab_id().to_owned();
        let client = crate::pty::PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "sleep 30".to_string()],
            &mine,
            24,
            80,
            100,
            &[],
        )
        .expect("spawn");
        engine.providers.insert(tab, client);

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        crate::engine::test_support::finish_mount_check(&mut engine);

        assert!(
            engine.terminating_ptys.iter().any(|entry| entry
                .owner
                .as_ref()
                .is_some_and(|owner| owner.session_id == "x1")),
            "the agent's program was asked to stop, not dropped"
        );
        assert!(engine.sessions.is_empty());
        assert!(
            engine
                .session_store
                .load_sessions()
                .unwrap()
                .iter()
                .all(|session| session.id != "x1"),
            "the record is gone from the store"
        );
        let last = pump_until(&mut engine, is_completion);
        let finals = statuses(&last);
        assert_eq!(finals.len(), 1);
        let short = crate::home_path::shorten_home(&mine);
        assert_eq!(finals[0].tone, StatusTone::Info, "{}", finals[0].message);
        assert_eq!(
            finals[0].message,
            format!(
                "Deleted project \"demo\" and its 2 agents. 1 worktree was removed, and the \
                 worktree you made at {short} stays as it is."
            )
        );
        assert!(!worktrees[0].exists());
        assert_persons_worktree_untouched(&repo, &mine, "mine");
    }

    /// A worktree the person made inside an agent's managed worktree keeps
    /// that managed worktree through a project delete, and the final names
    /// the managed one as kept, saying why.
    #[test]
    fn a_project_delete_keeps_a_managed_worktree_holding_the_persons_worktree() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let nested = worktrees[0].join("nested");
        persons_worktree(&mut engine, &repo, &nested, "nested", "x1");
        // The person's agent first, the hostile order: its record goes before
        // the managed worktree's removal looks for what is inside it.
        engine.sessions.rotate_right(1);

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        let mut finals = statuses(&crate::engine::test_support::finish_mount_check(
            &mut engine,
        ));
        if finals.iter().all(|status| status.tone == StatusTone::Busy) {
            finals = statuses(&pump_until(&mut engine, is_completion));
        }
        let finals: Vec<_> = finals
            .into_iter()
            .filter(|status| status.tone != StatusTone::Busy)
            .collect();
        assert_eq!(finals.len(), 1, "{finals:?}");
        assert_eq!(finals[0].tone, StatusTone::Warning, "{}", finals[0].message);
        let outer = crate::home_path::shorten_home(&worktrees[0]);
        let inner = crate::home_path::shorten_home(&nested);
        assert!(
            finals[0].message.contains(&format!(
                "Deleted project \"demo\" and its 2 agents. The worktree at {outer} was kept: \
                 the worktree you made at {inner} is inside it, and dux never removes a worktree \
                 you made, so this one stays with its branch one; move that worktree out with \
                 git worktree move, then delete this one yourself if you no longer want it. The \
                 worktree you made at {inner} stays as it is."
            )),
            "{}",
            finals[0].message
        );
        assert!(
            worktrees[0].join("f.txt").is_file(),
            "the managed worktree stays"
        );
        assert_persons_worktree_untouched(&repo, &nested, "nested");
        assert!(engine.sessions.is_empty());
    }

    /// Removing a project and keeping its worktrees lists the worktree the
    /// person made as kept, as theirs, beside dux's own kept worktree.
    #[test]
    fn a_project_removal_lists_the_persons_worktree_as_kept_as_theirs() {
        use crate::operations::{OperationKind, OperationPart, PartKind, PartOutcome};
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        engine
            .session_store
            .upsert_session(&engine.sessions[0].clone())
            .unwrap();
        let mine = tmp.path().join("elsewhere").join("mine");
        persons_worktree(&mut engine, &repo, &mine, "mine", "x1");

        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::RemoveProject {
                    project_id: "p1".to_string(),
                },
                OperationKind::ProjectRemove,
            )
            .expect("the removal dispatches");
        let view = engine
            .operations
            .view(&outcome.operation_id.unwrap(), std::time::Instant::now())
            .unwrap();

        assert_eq!(
            view.parts,
            vec![
                OperationPart {
                    part: PartKind::Worktree,
                    subject: worktrees[0].to_string_lossy().into_owned(),
                    outcome: PartOutcome::Kept,
                    reason: None,
                },
                OperationPart {
                    part: PartKind::Worktree,
                    subject: mine.to_string_lossy().into_owned(),
                    outcome: PartOutcome::Kept,
                    reason: Some("a worktree you made, which dux never removes".to_string()),
                },
            ]
        );
        assert_persons_worktree_untouched(&repo, &mine, "mine");
    }

    /// The worktree manager refuses to remove a managed worktree with a worktree
    /// the person made inside it, naming that agent as one in their own
    /// worktree, not as a standalone agent.
    #[test]
    fn the_manager_refuses_a_managed_worktree_holding_the_persons_worktree() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        engine.sessions.retain(|session| session.id != "s-one");
        let nested = worktrees[0].join("nested");
        persons_worktree(&mut engine, &repo, &nested, "nested", "x1");

        let admission = engine
            .admit_manager_removal(
                "p1",
                &worktrees[0],
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Delete,
                ),
            )
            .expect("known project");
        let crate::worktree_manager::RemovalAdmission::Refused(
            crate::worktree_manager::RemovalOutcome::Busy { reason },
        ) = admission
        else {
            panic!("the removal is refused as busy");
        };
        assert_eq!(
            reason.plain(),
            format!(
                "agent \"x1-title\" runs in a worktree you made at {}; move that worktree out \
                 with git worktree move, or remove it with git worktree remove, first",
                crate::home_path::shorten_home(&nested)
            )
        );
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// Deleting a managed agent with its worktree keeps that worktree while a
    /// worktree the person made is inside it, and says why in its final.
    #[test]
    fn a_delete_keeps_a_managed_worktree_holding_the_persons_worktree() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let nested = worktrees[0].join("nested");
        persons_worktree(&mut engine, &repo, &nested, "nested", "x1");

        assert!(matches!(
            engine.begin_delete_session("s-one", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        engine.finish_delete_session_memory("s-one");
        let EventReaction::WorktreeRemoveFailed { message, .. } =
            pump_until(&mut engine, is_completion)
        else {
            panic!("the worktree is kept");
        };
        let outer = crate::home_path::shorten_home(&worktrees[0]);
        let inner = crate::home_path::shorten_home(&nested);
        assert!(
            message.message().contains(&format!(
                "Kept the worktree at {outer}: agent \"x1-title\" runs in a worktree you made \
                 at {inner}, inside it, and dux never removes a worktree you made or stops its \
                 agent to make way."
            )),
            "{}",
            message.message()
        );
        assert!(worktrees[0].join("f.txt").is_file());
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// A worktree the person added by hand at `at` on its own `branch`, with
    /// work in it that is not committed, and no agent in it.
    fn add_persons_worktree(repo: &Path, at: &Path, branch: &str) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        git(
            repo,
            &["worktree", "add", "-b", branch, at.to_str().unwrap()],
        );
        std::fs::write(at.join("notes.txt"), "my own work\n").unwrap();
    }

    /// A program running in `folder` as agent `id`'s tab: a delete of the
    /// agent holds its removal back until the program has stopped.
    fn program_running(engine: &mut Engine, id: &str, folder: &Path) {
        let tab = engine
            .sessions
            .iter()
            .find(|session| session.id == id)
            .unwrap()
            .slot_tab_id()
            .to_owned();
        let client = crate::pty::PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "sleep 30".to_string()],
            folder,
            24,
            80,
            100,
            &[],
        )
        .expect("spawn");
        if let Some(process) = client.process_session() {
            engine
                .process_registry
                .register(id, process, client.spawn_dir());
        }
        engine.providers.insert(tab, client);
    }

    /// Reap stopped programs, start the removals they held back, and process
    /// what the workers say until `done` matches; the reactions, its own last.
    fn reap_until(
        engine: &mut Engine,
        mut done: impl FnMut(&WorkerEvent) -> bool,
    ) -> Vec<EventReaction> {
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            for removal in engine.reap_terminating_ptys().removals {
                let _ = engine.dispatch_deferred_worktree_removal(removal);
            }
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            let hit = done(&event);
            seen.push(engine.process_worker_event(event));
            if hit {
                return seen;
            }
        }
        panic!("the expected worker event never arrived");
    }

    /// The sentence a kept worktree's final says of a worktree inside it.
    fn kept_for_inner(inner: &Path) -> String {
        format!(
            "the worktree at {}, which git lists, is inside it",
            crate::home_path::shorten_home(inner)
        )
    }

    /// A worktree of `repo`, a repository of its own made for the test, at
    /// `at` on branch `branch`, with an uncommitted file in it.
    fn other_repository_worktree(root: &Path, at: &Path, branch: &str) -> PathBuf {
        let other = root.join("other-repo");
        std::fs::create_dir_all(&other).unwrap();
        git(&other, &["init", "--initial-branch=main"]);
        git(&other, &["config", "user.email", "t@example.com"]);
        git(&other, &["config", "user.name", "t"]);
        std::fs::write(other.join("f.txt"), "theirs").unwrap();
        git(&other, &["add", "."]);
        git(&other, &["commit", "-m", "init"]);
        add_persons_worktree(&other, at, branch);
        other
    }

    /// A worktree of another repository inside a managed worktree keeps it
    /// through a delete of its agent, though git's list of the project's
    /// repository does not name it: dux looks in the folder itself. It is
    /// kept before anything in it is ended, so the agent's program still runs.
    #[test]
    fn a_delete_keeps_a_worktree_holding_another_repositorys_worktree_and_ends_nothing() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        let inner = worktree.join("vendor").join("theirs");
        let other = other_repository_worktree(tmp.path(), &inner, "theirs");
        let mut sleeper = spawn_sleeper(&worktree);
        let processes = processes_running(&sleeper);
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        let claim = engine.removal_coordination.ops.announce_removal(&worktree);
        let refused = crate::engine::perform_deferred_removal(
            "s-agent",
            &engine.projects[0].path,
            &managed,
            &crate::branch_history::BranchPlan::legacy(&managed, None, None),
            &processes,
            crate::engine::RemovalCoordinationInputs {
                claim,
                wait: Duration::from_secs(1),
                waiting_tx: None,
                registry: engine.process_registry.clone(),
                live: engine.process_registry.clone(),
                db_path: engine.paths.sessions_db_path.clone(),
            },
        )
        .expect_err("a worktree holding another repository's worktree is kept");
        let alive = sleeper.try_wait().unwrap().is_none();
        let _ = sleeper.kill();
        let _ = sleeper.wait();

        let text = refused.message();
        assert!(
            text.contains(&format!(
                "the worktree at {} is inside it",
                crate::home_path::shorten_home(&inner)
            )),
            "{text}"
        );
        assert!(alive, "nothing in the folder was ended: {text}");
        assert!(worktree.join("f.txt").is_file());
        assert!(branch_exists(&repo, "agent"));
        assert_persons_worktree_untouched(&other, &inner, "theirs");
    }

    /// When the project's repository is gone, git cannot list its worktrees,
    /// and the delete looks in the folder itself: a worktree there keeps it.
    #[test]
    fn a_delete_whose_repository_is_gone_keeps_a_worktree_holding_one() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["agent"]);
        let worktree = worktrees[0].clone();
        let inner = worktree.join("nested");
        add_persons_worktree(&repo, &inner, "nested");
        let moved = tmp.path().join("repo-moved");
        std::fs::rename(&repo, &moved).unwrap();
        let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
        let claim = engine.removal_coordination.ops.announce_removal(&worktree);
        let refused = crate::engine::perform_deferred_removal(
            "s-agent",
            &engine.projects[0].path,
            &managed,
            &crate::branch_history::BranchPlan::legacy(&managed, None, None),
            &crate::engine::RemovalProcesses::none(),
            crate::engine::RemovalCoordinationInputs {
                claim,
                wait: Duration::from_secs(1),
                waiting_tx: None,
                registry: engine.process_registry.clone(),
                live: engine.process_registry.clone(),
                db_path: engine.paths.sessions_db_path.clone(),
            },
        )
        .expect_err("a worktree holding one is kept");
        let text = refused.message();
        assert!(
            text.contains(&format!(
                "the worktree at {} is inside it",
                crate::home_path::shorten_home(&inner)
            )),
            "{text}"
        );
        assert!(inner.join("notes.txt").is_file());
        assert!(worktree.join("f.txt").is_file());
    }

    /// A worktree the person made inside a managed worktree, with no agent in
    /// it, keeps the managed worktree through a delete of its agent: nothing of
    /// dux's records it, so only git's own list can.
    #[test]
    fn a_delete_keeps_a_managed_worktree_holding_a_worktree_with_no_agent() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let nested = worktrees[0].join("nested");
        add_persons_worktree(&repo, &nested, "nested");

        assert!(matches!(
            engine.begin_delete_session("s-one", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        engine.finish_delete_session_memory("s-one");
        let EventReaction::WorktreeRemoveKept { reason, .. } =
            pump_until(&mut engine, is_completion)
        else {
            panic!("the worktree is kept, not failed");
        };
        let said = reason.message();
        assert!(said.contains(&kept_for_inner(&nested)), "{said}");
        assert!(said.contains("git worktree move"), "{said}");
        assert!(worktrees[0].join("f.txt").is_file());
        assert!(branch_exists(&repo, "one"), "the managed worktree's branch");
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// The delete of the outer agent waits behind its running program while
    /// the agent in the person's worktree inside it is deleted, its record
    /// gone: the removal that starts once the program stopped still keeps
    /// the outer worktree.
    #[test]
    fn a_parked_delete_keeps_the_outer_worktree_once_the_inner_agent_is_deleted() {
        let (mut engine, tmp) = test_engine();
        engine.config.shutdown_timeout_seconds = 1;
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let nested = worktrees[0].join("nested");
        persons_worktree(&mut engine, &repo, &nested, "nested", "x1");
        program_running(&mut engine, "s-one", &worktrees[0]);

        assert!(matches!(
            engine.begin_delete_session("s-one", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        engine.finish_delete_session_memory("s-one");
        assert!(matches!(
            engine.begin_delete_session("x1", crate::engine::WorktreeOnDelete::Keep, None),
            BeginDeleteSessionOutcome::Inline { .. }
        ));
        engine.finish_delete_session("x1").unwrap();
        assert!(engine.sessions.is_empty());

        let done = reap_until(&mut engine, is_completion);
        let Some(EventReaction::WorktreeRemoveKept { reason, .. }) = done.last() else {
            panic!("the worktree is kept, not failed: {done:?}");
        };
        assert!(
            reason.message().contains(&kept_for_inner(&nested)),
            "{}",
            reason.message()
        );
        assert!(worktrees[0].join("f.txt").is_file());
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// The delete of a managed agent whose worktree holds the person's
    /// worktree, whose own agent was deleted while its program still stops,
    /// keeps the worktree for the worktree inside it and never calls the
    /// person's agent a standalone one.
    #[test]
    fn a_delete_kept_for_the_persons_worktree_never_calls_its_agent_standalone() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let nested = worktrees[0].join("nested");
        persons_worktree(&mut engine, &repo, &nested, "nested", "x1");
        // What the person's agent started still runs after the agent went:
        // dux registered it as never ended by a removal.
        let mut sleeper = spawn_sleeper(&nested);
        engine.process_registry.register_standalone(
            "x1",
            crate::process_sessions::ProcessSession::started_now(sleeper.id()),
            &nested,
        );
        engine.sessions.retain(|session| session.id != "x1");

        assert!(matches!(
            engine.begin_delete_session("s-one", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        engine.finish_delete_session_memory("s-one");
        let done = reap_until(&mut engine, is_completion);
        let said = done
            .iter()
            .map(|reaction| match reaction {
                EventReaction::WorktreeRemoveKept { reason, .. } => reason.message().to_string(),
                EventReaction::WorktreeRemoveFailed { message, .. } => {
                    message.message().to_string()
                }
                other => statuses(other)
                    .into_iter()
                    .map(|status| status.message)
                    .collect::<Vec<_>>()
                    .join(" | "),
            })
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        assert!(said.contains(&kept_for_inner(&nested)), "{said}");
        assert!(!said.contains("standalone"), "{said}");
        assert!(worktrees[0].join("f.txt").is_file());
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// A project deleted while the delete of its managed agent already waits
    /// behind that agent's program: the person's agent inside it leaves with
    /// the project, and the managed worktree is still kept, said in the one final.
    #[test]
    fn a_project_delete_keeps_the_outer_worktree_whose_delete_was_under_way() {
        let (mut engine, tmp) = test_engine();
        engine.config.shutdown_timeout_seconds = 1;
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        engine
            .session_store
            .upsert_session(&engine.sessions[0].clone())
            .unwrap();
        let nested = worktrees[0].join("nested");
        persons_worktree(&mut engine, &repo, &nested, "nested", "x1");
        program_running(&mut engine, "s-one", &worktrees[0]);
        assert!(matches!(
            engine.begin_delete_session("s-one", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        let _ = crate::engine::test_support::finish_mount_check(&mut engine);
        let done = reap_until(&mut engine, is_completion);
        let finals: Vec<_> = done
            .iter()
            .flat_map(statuses)
            .filter(|status| status.tone != StatusTone::Busy)
            .collect();
        assert_eq!(finals.len(), 1, "{finals:?}");
        let outer = crate::home_path::shorten_home(&worktrees[0]);
        assert!(
            finals[0]
                .message
                .contains(&format!("The worktree at {outer} was kept: ")),
            "{}",
            finals[0].message
        );
        assert!(
            finals[0].message.contains(&kept_for_inner(&nested)),
            "{}",
            finals[0].message
        );
        assert!(
            !finals[0].message.contains("could not be removed"),
            "{}",
            finals[0].message
        );
        assert!(
            !finals[0].message.contains("worktree manager"),
            "the project's manager is gone with it: {}",
            finals[0].message
        );
        assert!(engine.sessions.is_empty());
        assert!(worktrees[0].join("f.txt").is_file());
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// A project deleted while the removal of its managed agent's worktree is
    /// already running, worded then for a project that stays: the worktree is
    /// kept for the worktree inside it, and the deletion's final sends the
    /// person to no worktree manager, which went with the project.
    #[test]
    fn a_project_delete_meeting_a_running_removal_never_points_at_its_manager() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        engine
            .session_store
            .upsert_session(&engine.sessions[0].clone())
            .unwrap();
        let nested = worktrees[0].join("nested");
        add_persons_worktree(&repo, &nested, "nested");
        assert!(matches!(
            engine.begin_delete_session("s-one", crate::engine::WorktreeOnDelete::Remove, None),
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        let _ = crate::engine::test_support::finish_mount_check(&mut engine);
        let done = reap_until(&mut engine, is_completion);
        let finals = done
            .iter()
            .map(|reaction| match reaction {
                EventReaction::WorktreeRemoveKept { reason, .. } => reason.message().to_string(),
                other => statuses(other)
                    .into_iter()
                    .filter(|status| status.tone != StatusTone::Busy)
                    .map(|status| status.message)
                    .collect::<Vec<_>>()
                    .join(" | "),
            })
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(finals.contains(&kept_for_inner(&nested)), "{finals}");
        assert!(!finals.contains("worktree manager"), "{finals}");
        assert!(finals.contains("delete this one yourself"), "{finals}");
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// A removal recorded before a quit and finished at the next start keeps
    /// the worktree while a worktree the person made is inside it.
    #[test]
    fn a_resumed_removal_keeps_a_worktree_holding_the_persons_worktree() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let nested = worktrees[0].join("nested");
        add_persons_worktree(&repo, &nested, "nested");
        let session = engine.sessions.remove(0);
        let managed = session.workspace.as_managed().unwrap().clone();
        engine
            .session_store
            .insert_pending_worktree_removal(&crate::storage::PendingWorktreeRemoval {
                session_id: session.id.clone(),
                label: "one".to_string(),
                project_path: repo.to_string_lossy().into_owned(),
                branches: crate::branch_history::BranchPlan::legacy(&managed, None, None),
                managed,
                process_sessions: Vec::new(),
                process_snapshot: Vec::new(),
                process_registry: crate::process_sessions::RegistrySnapshot::default(),
            })
            .unwrap();

        engine.resume_pending_worktree_removals();
        let done = pump_until(&mut engine, |event| {
            matches!(event, WorkerEvent::StatusOpCompleted { .. })
        });
        let said: Vec<_> = statuses(&done).into_iter().map(|s| s.message).collect();
        assert!(
            said.iter()
                .any(|message| message.contains(&kept_for_inner(&nested))),
            "{said:?}"
        );
        assert!(worktrees[0].join("f.txt").is_file());
        assert!(branch_exists(&repo, "one"));
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// The worktree manager keeps a worktree with no agent while a worktree
    /// the person made, also with no agent, is inside it.
    #[test]
    fn the_manager_keeps_a_worktree_holding_a_worktree_with_no_agent() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        engine.sessions.clear();
        let nested = worktrees[0].join("nested");
        add_persons_worktree(&repo, &nested, "nested");

        let admission = engine
            .admit_manager_removal(
                "p1",
                &worktrees[0],
                crate::worktree_manager::RemovalAsked::Duxs(
                    crate::worktree_manager::BranchRemoval::Delete,
                ),
            )
            .expect("known project");
        let crate::worktree_manager::RemovalAdmission::Admitted(removal) = admission else {
            panic!("nothing of dux's records the inner worktree: {admission:?}");
        };
        let outcome = removal.run();
        let Err(crate::worktree_manager::RemovalError::InTheWay(said)) = &outcome else {
            panic!("the worktree is kept: {outcome:?}");
        };
        assert!(said.plain().contains(&kept_for_inner(&nested)), "{said:?}");
        assert!(worktrees[0].join("f.txt").is_file());
        assert!(branch_exists(&repo, "one"));
        assert_persons_worktree_untouched(&repo, &nested, "nested");
    }

    /// Removing a project and keeping its worktrees asks each agent's program
    /// to stop the way a delete does, the program of the agent in the
    /// person's worktree included, rather than dropping it.
    #[test]
    fn removing_a_project_stops_its_agents_programs_the_orderly_way() {
        let (mut engine, tmp) = test_engine();
        let (repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        engine
            .session_store
            .upsert_session(&engine.sessions[0].clone())
            .unwrap();
        let mine = tmp.path().join("elsewhere").join("mine");
        persons_worktree(&mut engine, &repo, &mine, "mine", "x1");
        program_running(&mut engine, "s-one", &worktrees[0]);
        program_running(&mut engine, "x1", &mine);

        engine
            .apply(Command::RemoveProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();

        assert!(engine.sessions.is_empty());
        for id in ["s-one", "x1"] {
            assert!(
                engine.terminating_ptys.iter().any(|entry| entry
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.session_id == id)),
                "agent {id}'s program was asked to stop, not dropped"
            );
        }
        assert!(worktrees[0].join("f.txt").is_file());
        assert_persons_worktree_untouched(&repo, &mine, "mine");
    }

    #[test]
    fn project_delete_keeping_occupied_folder_names_it_once_with_chips_and_one_instruction() {
        use crate::model::{
            AgentSession, AgentWorkspace, FolderOrigin, FolderWorkspace, ProviderKind,
            SessionStatus,
        };
        use crate::prose::ProseSegment;

        let (mut engine, tmp) = test_engine();
        let (_repo, worktrees) = world(&mut engine, tmp.path(), &["one"]);
        let worktree = worktrees[0].clone();
        let short = crate::home_path::shorten_home(&worktree);
        // A standalone agent lives in a subfolder inside the project's worktree.
        let sub = worktree.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let short_sub = crate::home_path::shorten_home(&sub);
        let now = chrono::Utc::now();
        let solo = AgentSession {
            id: "s-solo".into(),
            slot_tab_id: "s-solo-slot".into(),
            provider: ProviderKind::new("codex"),
            title: Some("solo".into()),
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: AgentWorkspace::Folder(FolderWorkspace {
                folder_path: sub.to_string_lossy().into_owned(),
                origin: FolderOrigin::Chosen,
            }),
        };
        engine.session_store.upsert_session(&solo).unwrap();
        engine.sessions.push(solo);

        engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        let done = pump_until(&mut engine, is_completion);
        let finals = statuses(&done);
        assert_eq!(finals.len(), 1);
        let final_status = &finals[0];
        assert_eq!(final_status.tone, StatusTone::Warning);
        assert!(final_status.sticky);
        let segments = final_status
            .segments
            .as_deref()
            .expect("project deletion final must carry prose segments");
        assert_eq!(
            segments
                .iter()
                .filter(|seg| matches!(seg, ProseSegment::Name { name, .. } if name == &short))
                .count(),
            1,
            "folder must be named once: {}",
            final_status.message
        );
        assert!(
            !final_status.message.contains("worktree manager"),
            "deleted project has no worktree manager: {}",
            final_status.message
        );
        assert!(
            !final_status.message.contains("Delete each folder yourself"),
            "must not append a second instruction when the occupant reason already instructs: {}",
            final_status.message
        );
        assert!(
            segments.contains(&ProseSegment::Name {
                name: short_sub,
                quoted: false,
            }),
            "occupant subfolder must be a chip: {segments:?}"
        );
        assert!(
            segments.contains(&ProseSegment::Name {
                name: "solo".into(),
                quoted: true,
            }),
            "occupant name must be a chip: {segments:?}"
        );
        assert!(worktree.exists());
    }

    /// A final with a worktree that could not be removed still says how many
    /// were, and a worktree kept for one of the person's inside it is said as
    /// kept with its branch, not as one that could not be removed.
    #[test]
    fn a_project_final_counts_what_went_and_says_what_was_kept() {
        use crate::engine::{Final, KeptReason};
        use crate::prose::Prose;
        let outcome = ProjectDeletionOutcome {
            refused: None,
            project_name: "demo".into(),
            agents: 4,
            failures: vec![(
                "/w/busy".into(),
                KeptReason::NeedsInstruction(Prose::from("permission denied")),
            )],
            removed: 1,
            kept_holding: vec![(
                "/w/outer".into(),
                persons_worktree_inside_reason("/w/outer/mine", "outer"),
            )],
            kept_own: vec!["/w/outer/mine".into()],
            persist_failure: None,
        };
        let Final::Message { text, tone, .. } = project_deletion_final(&outcome) else {
            panic!("expected Final::Message");
        };
        assert_eq!(tone, StatusTone::Warning);
        assert_eq!(
            text,
            "Deleted project \"demo\" and its 4 agents and removed 1 worktree, but 1 worktree \
             could not be removed and is still on disk: /w/busy (permission denied). Delete each \
             folder yourself once nothing is using it. The worktree at /w/outer was kept: the \
             worktree you made at /w/outer/mine is inside it, and dux never removes a worktree \
             you made, so this one stays with its branch outer; move that worktree out with git \
             worktree move, then delete this one yourself if you no longer want it. The worktree \
             you made at /w/outer/mine stays as it is."
        );
    }

    #[test]
    fn project_deletion_final_with_mixed_reasons_instructs_only_folders_that_need_it() {
        use crate::engine::{Final, KeptReason, Occupant};
        use crate::prose::{Prose, ProseSegment};

        let occupied_reason = Occupant::Agent {
            id: "a1".into(),
            label: "solo".into(),
            directory: "/tmp/wt/occupied/sub".into(),
            kind: crate::model::AgentWorkspaceKind::Folder,
            exact: false,
        }
        .reason_for(Path::new("/tmp/wt/occupied"));
        let needs_reason = KeptReason::NeedsInstruction(Prose::from("a terminal open in it"));

        let mixed = ProjectDeletionOutcome {
            refused: None,
            project_name: "demo".into(),
            agents: 2,
            failures: vec![
                ("/tmp/wt/occupied".into(), occupied_reason),
                ("/tmp/wt/busy".into(), needs_reason.clone()),
            ],
            removed: 0,
            kept_holding: Vec::new(),
            kept_own: Vec::new(),
            persist_failure: None,
        };
        let Final::Message {
            tone,
            text,
            segments,
            sticky,
            ..
        } = project_deletion_final(&mixed)
        else {
            panic!("expected Final::Message");
        };
        assert_eq!(tone, StatusTone::Warning);
        assert!(sticky);
        assert_eq!(
            text,
            "Deleted project \"demo\" and its 2 agents, but 2 worktrees could not be removed and \
             are still on disk: /tmp/wt/occupied (standalone agent \"solo\" runs in \
             /tmp/wt/occupied/sub; delete that agent, or move its folder out, first); /tmp/wt/busy \
             (a terminal open in it; delete it yourself once nothing is using it)."
        );
        let segments = segments.expect("mixed project deletion final must carry prose segments");
        for folder in ["/tmp/wt/occupied", "/tmp/wt/busy"] {
            assert_eq!(
                segments
                    .iter()
                    .filter(|seg| matches!(seg, ProseSegment::Name { name, .. } if name == folder))
                    .count(),
                1,
                "{folder} must be named once as a chip: {segments:?}"
            );
        }

        // When every kept folder needs an instruction, the shared closing sentence stays.
        let all_need = ProjectDeletionOutcome {
            refused: None,
            project_name: "demo".into(),
            agents: 2,
            failures: vec![
                ("/tmp/wt/one".into(), needs_reason),
                (
                    "/tmp/wt/two".into(),
                    KeptReason::NeedsInstruction(Prose::from("permission denied")),
                ),
            ],
            removed: 0,
            kept_holding: Vec::new(),
            kept_own: Vec::new(),
            persist_failure: None,
        };
        let Final::Message { text: all_text, .. } = project_deletion_final(&all_need) else {
            panic!("expected Final::Message");
        };
        assert_eq!(
            all_text,
            "Deleted project \"demo\" and its 2 agents, but 2 worktrees could not be removed and \
             are still on disk: /tmp/wt/one (a terminal open in it); /tmp/wt/two (permission \
             denied). Delete each folder yourself once nothing is using it."
        );
    }
}
