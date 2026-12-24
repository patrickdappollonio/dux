//! The `Command` enum, the engine-operation vocabulary. Every mutation or
//! background spawn the Engine performs is named here and dispatched through
//! `Engine::apply`.

use std::path::PathBuf;

use crate::git::FileTracking;

use crate::engine::events::{
    BeginDeleteSessionView, DeleteTerminalView, DispatchAgentLaunchView, EventReaction,
    FinishDeleteSessionView, ProjectPersistenceOutcome, ProjectPersistenceView, StatusUpdate,
    WorktreeRemoval,
};
use crate::engine::{CommandWorkerSpec, Engine, InFlightKey};
use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::model::Project;
use crate::text::count_of;
use crate::worker::{
    AgentLaunchFailedData, AgentLaunchRequest, CreateAgentRequest, ProjectPersistenceAction,
    PullOutcome, PullTarget, WorkerEvent,
};

/// What the Engine should do. Variants carry their payload; the Engine does the
/// domain work and returns an `EventReaction` for any view follow-up.
#[derive(Debug)]
pub enum Command {
    /// Complete a deletion that's already past its git step: the async
    /// `WorktreeRemoveCompleted` callback.
    FinishDeleteSession {
        /// The agent being deleted.
        session_id: String,
        /// What happened to its worktree, for the status the delete reports.
        removal: WorktreeRemoval,
        /// Whether the finish reports a status; `false` when the caller keys
        /// its own.
        update_status: bool,
    },
    /// Modal entrypoint: branches between async git-removal worker and
    /// inline finish.
    BeginDeleteSession {
        /// The agent to delete.
        session_id: String,
        /// Whether its worktree goes too.
        delete_worktree: bool,
        /// The older single "also delete the branch" answer. See
        /// [`crate::branch_history::BranchDeleteRequest::from_legacy`].
        delete_branch: Option<bool>,
        /// Both delete-dialog boxes' answers, when the caller sends them.
        branches: Option<crate::branch_history::BranchAnswersWire>,
        /// Whether a standalone agent's folder goes too; asking for one dux
        /// did not create is refused. `None` leaves it to who made the folder.
        delete_folder: Option<bool>,
    },
    /// Persist a project mutation. `Add` is handled inline in `apply`; every
    /// other action runs on the background worker and reports back on a later
    /// drain.
    PersistProject {
        /// The change to save.
        action: Box<ProjectPersistenceAction>,
        /// The op whose final the completion handler resolves, if any. The
        /// post-worker config write is fallible and can produce a third outcome
        /// the worker never sees.
        status_op_id: Option<String>,
    },

    /// Clone `url` into `path` as a new project and start an agent there; see
    /// [`crate::clone_project`]. `pull_request` chooses the PR, `add_existing`
    /// adopts the checkout already at `path`.
    CloneProject {
        /// The address to clone from.
        url: String,
        /// The folder to clone into, or to add with `add_existing`.
        path: String,
        /// The agent's name, or `None` for a random one.
        agent_name: Option<String>,
        /// Whether the New agent dialog asked for a random name.
        random_name: bool,
        /// The pull request the agent is created from, if any.
        pull_request: Option<crate::pr_reference::PullRequestCloneTarget>,
        /// Add the existing checkout at `path` instead of cloning.
        add_existing: bool,
        /// With `pull_request`: the agreement to a review copy given before
        /// the clone or the add.
        review_copy: crate::clone_project::UpfrontReviewCopy,
    },

    /// Remove a project and cascade-delete its agents' records and runtime,
    /// keeping their worktrees on disk. A ghost project id that exists only
    /// through orphaned sessions clears those and deletes no project record.
    RemoveProject {
        /// The project to remove.
        project_id: String,
        /// Its display name, for the status.
        project_name: String,
    },

    /// Delete a project, cascading to its agents' records, runtime and
    /// worktrees: the destructive counterpart to `RemoveProject`. Each session
    /// goes through `begin_delete_session`, refused while a removal or launch runs.
    DeleteProject {
        /// The project to delete.
        project_id: String,
        /// Its display name, for the status.
        project_name: String,
    },

    /// Spawn the create-agent worker, or return an error status when another
    /// create is already in flight; `term_size` comes from the caller because
    /// `crossterm::terminal::size()` is binary-only.
    DispatchCreateAgentRequest {
        /// What to create.
        request: Box<CreateAgentRequest>,
        /// The busy shown while the create runs.
        busy_message: crate::status_text::StatusText,
        /// The caller's terminal size, as columns and rows.
        term_size: (u16, u16),
    },

    /// Spawn the agent-launch worker. Returns a typed view carrying
    /// `launched: bool`; an already-in-flight launch carries `false`.
    DispatchAgentLaunch {
        /// The launch to run.
        request: Box<AgentLaunchRequest>,
    },

    /// Stage a single file with a synchronous git call on the calling thread.
    /// Returns `EventReaction::Nothing` on success; an `Err` propagates.
    StageFile {
        /// The worktree the file is in.
        worktree_path: PathBuf,
        /// The file, relative to the worktree.
        path: String,
    },

    /// Unstage a single file. Same shape as `StageFile`: synchronous git
    /// call, `EventReaction::Nothing` on success, `Err` on failure.
    UnstageFile {
        /// The worktree the file is in.
        worktree_path: PathBuf,
        /// The file, relative to the worktree.
        path: String,
    },

    /// Discard a single unstaged file's changes on a worker, with a keyed busy
    /// and a final; `is_untracked` selects `git checkout -- <path>` or `rm`.
    /// Destructive, and refused when the path is no longer what was confirmed.
    DiscardFile {
        /// The worktree the file is in.
        worktree_path: PathBuf,
        /// The file, relative to the worktree.
        path: String,
        /// Whether the file is untracked, so the discard deletes it.
        is_untracked: bool,
        /// What the row the user confirmed was: the discard is refused when
        /// the path is no longer that (a file a folder has replaced, a folder
        /// that became a repository), rather than deleting something else.
        confirmed: crate::git::ConfirmedEntry,
    },

    /// [`Command::DiscardFile`] for a file classified against LIVE git status
    /// on the worker, right before the discard, rather than by the caller.
    DiscardFileLive {
        /// The worktree the file is in.
        worktree_path: PathBuf,
        /// The file, relative to the worktree.
        path: String,
    },

    /// Commit the staged changes with `message` on a worker, which first runs
    /// the shared preflight against live git status. The caller pre-formats
    /// `success_message` because it depends on view-side bindings.
    CommitChanges {
        /// The worktree to commit in.
        worktree_path: PathBuf,
        /// The commit message.
        message: String,
        /// The line reported when the commit lands.
        success_message: String,
    },

    /// Spawn a `git push` worker and return its busy immediately; the worker's
    /// keyed final replaces it when the push ends.
    Push {
        /// The worktree whose branch is pushed.
        worktree_path: PathBuf,
    },

    /// Spawn a `git pull` worker for a project's leading branch or the current
    /// session's branch. Completion arrives as `WorkerEvent::PullCompleted`.
    Pull {
        /// The repository to pull.
        repo_path: PathBuf,
        /// What the pull is of.
        target: PullTarget,
        /// The busy shown while the pull runs.
        busy_message: crate::status_text::StatusText,
        /// The refusal while a pull of the same worktree runs. A session pull's
        /// only; a project pull uses
        /// [`crate::engine::project_folder_busy_message`] instead.
        already_running_message: crate::status_text::StatusText,
    },

    /// Open a filesystem path via the user's OS handler, off the engine
    /// thread. Returns a keyed busy; the worker's keyed final replaces it with
    /// the outcome.
    OpenPath {
        /// The path to open.
        path: PathBuf,
        /// What the path is, for the status line ("session worktree", say).
        target: String,
    },

    /// Toggle a session's `auto_reopen_enabled` flag, persisting first so a
    /// failed write leaves the in-memory value unchanged.
    ToggleAgentAutoReopen {
        /// The agent changed.
        session_id: String,
        /// The agent's name as the caller showed it, for the status.
        branch_name: String,
        /// Whether the agent now reopens at startup.
        new_enabled: bool,
    },

    /// Remove a companion terminal from the engine: its child is sent SIGTERM
    /// and moved to the terminating set, which force-kills it after the grace.
    DeleteTerminal {
        /// The terminal to close.
        terminal_id: String,
        /// Whether a terminal already closing is force-stopped now.
        force: bool,
    },

    /// Close a row of project or standalone terminals, every tab closed as
    /// [`Command::DeleteTerminal`] closes one. Refused for a row that is not open.
    DeleteTerminalRow {
        /// The row to close.
        row_id: String,
        /// Whether the row's tabs already closing are force-stopped now.
        force: bool,
    },

    /// Persist the global `env` block to the user config file, rolling the
    /// in-memory env back if the synchronous write fails.
    PersistGlobalEnv {
        /// The new global environment.
        env: std::collections::BTreeMap<String, String>,
    },

    /// Reload the user config from disk, validate it, and resync project
    /// records against the session store, opening a barrier that closes when
    /// the surface's reload worker posts `WorkerEvent::ConfigReloadReady`.
    ReloadConfig,

    /// Write a canonical, fully-templated config to disk, overwriting the
    /// existing file to restore a known-good config after a failed reload.
    RecoverConfig,

    /// Persist a global custom order for every agent. `session_ids` must be
    /// exactly the full set of session ids, or the engine returns an actionable
    /// error and touches nothing.
    ReorderAgents {
        /// Every agent, in the new order.
        session_ids: Vec<String>,
    },

    /// Persist a custom display order for the workspace's projects, under the
    /// same strict validation as [`Command::ReorderAgents`].
    ReorderProjects {
        /// Every project, in the new order.
        project_ids: Vec<String>,
    },

    /// Persist a global runtime order for every companion terminal, whatever
    /// its owner. `terminal_ids` must be exactly the full set of current ids;
    /// terminals are runtime-only, so nothing is written to storage.
    ReorderTerminals {
        /// Every terminal, in the new order.
        terminal_ids: Vec<String>,
    },

    /// Put a project or standalone terminal's row right after `after_agent` in
    /// the agents list's manual order, or first when `None`. Refused for an
    /// unknown terminal and for an agent's own terminal, which is not a row.
    PlaceTerminalInList {
        /// The terminal whose row moves.
        terminal_id: String,
        /// The agent its row sits right after, `None` for the top.
        after_agent: Option<String>,
    },

    /// Put the tabs of one row of project or standalone terminals in a new
    /// order. `terminal_ids` must be exactly the row's tabs; the row keeps its
    /// place in the list. Runtime only.
    ReorderTerminalRowTabs {
        /// The row whose tabs move.
        row_id: String,
        /// Every tab of the row, in the new order.
        terminal_ids: Vec<String>,
    },

    /// Persist a new left-to-right order for ONE agent's provider tabs, the slot
    /// tab included. `tab_ids` must be exactly the agent's current tabs; which
    /// tab holds the slot does not change, and nothing reads the order.
    ReorderAgentTabs {
        /// The agent whose strip reorders.
        session_id: String,
        /// Every tab of the agent, in the new order.
        tab_ids: Vec<String>,
    },

    /// Wholesale-replace the `[macros]` config and persist it, last write wins.
    /// A failed write leaves the new macros active for the session.
    UpdateMacros {
        /// The whole new macro list.
        macros: crate::config::MacrosConfig,
    },

    /// A change to the macro list or the global environment, kept as asked so a
    /// change a reload deferred runs against the config as it is when it runs.
    ChangeConfigSet(ConfigSetChange),

    /// Point the changed-files watch at a session's worktree, or clear it with
    /// `None`. The lists are computed on a one-shot worker, keeping git off the
    /// engine thread, and the refreshed view is the feedback.
    WatchChangedFiles {
        /// The agent whose worktree is watched, or `None` to stop watching.
        session_id: Option<String>,
    },
}

/// The commit's refusal when its message is empty.
pub const COMMIT_EMPTY_MESSAGE: &str = "Enter a commit message first.";

/// The commit's refusal when nothing is staged.
pub const COMMIT_NOTHING_STAGED: &str = "Nothing is staged, so there is nothing to commit. Stage the changes you want in the commit, then commit again.";

impl Engine {
    /// One discard of a changes-pane row, on a worker. `untracked` is the
    /// caller's classification, or `None` to classify against live git status.
    fn discard(
        &mut self,
        worktree_path: PathBuf,
        path: String,
        untracked: Option<bool>,
        confirmed: crate::git::ConfirmedEntry,
    ) -> anyhow::Result<EventReaction> {
        let _engine_thread = crate::engine::destructive_guard::engine_thread();
        let hold = self.hold_for_git_change(&worktree_path, "discard the change")?;
        let driven = self
            .admit_write(&crate::engine::RowChange::NoRow)
            .unwrap_or_default();
        let target = worktree_path.join(&path);
        // A folder, nested repository or untracked link is removed whole through the
        // destructive protocol: claim in memory, ask occupancy under the claim, then
        // clear and delete on a worker; the engine thread never touches the session DB.
        // A link confirmed as a file is found to be one on the worker.
        if matches!(confirmed, crate::git::ConfirmedEntry::File) {
            let check = self.destructive_check(&target);
            if untracked != Some(false)
                && let Some(refused) = check.refused_now_prose("delete")
            {
                return Err(anyhow::Error::new(
                    crate::answer::Refused::in_the_way_prose(refused),
                ));
            }
            return Ok(self.discard_file(hold, driven, worktree_path, path, untracked, check));
        }
        let claim = self
            .worktree_ops()
            .claim_for_destructive_as(&target, std::time::Duration::ZERO, "a changes-pane delete")
            .map_err(|reason| {
                anyhow::Error::new(crate::answer::Refused::in_the_way_prose(
                    reason.prose("delete", &target),
                ))
            })?;
        let check = self.destructive_check(&target);
        if let Some(refused) = check.refused_now_prose("delete") {
            return Err(anyhow::Error::new(
                crate::answer::Refused::in_the_way_prose(refused),
            ));
        }
        let op = crate::engine::status_op(crate::status_text!["Deleting ", q(path), "\u{2026}"])
            .on_success(|message: &crate::status_text::StatusText| {
                crate::engine::Final::info(message.clone())
            })
            .on_failure(|error: &GitOpError| match error {
                GitOpError::Prose(prose) => crate::engine::Final::error(prose.clone()),
                GitOpError::Plain(error) => {
                    crate::engine::Final::error(crate::git::failure_reason_chain(error))
                }
            });
        let key = op.key().to_string();
        Ok(
            self.spawn_changes_op(&worktree_path.clone(), "delete it", op, move |turn| {
                if let Some(refused) = driven.refusal_deleting(&target) {
                    return Err(GitOpError::Prose(refused.prose()));
                }
                let watch = check.clone();
                watch
                    .unless_silent(crate::folder_wait::Doing::Deleting, Some(key), move || {
                        let _held = (hold, turn);
                        let tracking = classify_discard_tracking(&worktree_path, &path, untracked)?;
                        // The discard refuses anything no longer what was confirmed, so a
                        // success is the kind the user confirmed.
                        let mut refused_prose = None;
                        let went = crate::git::discard_confirmed(
                            &worktree_path,
                            &path,
                            tracking,
                            Some(confirmed),
                            || {
                                check.clear_prose(&[&claim], "delete").map_err(|prose| {
                                    let plain = prose.plain();
                                    refused_prose = Some(prose);
                                    crate::destructive::Refused(plain)
                                })
                            },
                        )
                        .map_err(|err| match refused_prose {
                            Some(prose) => GitOpError::Prose(prose),
                            None => GitOpError::from(err),
                        })?;
                        Ok(discard_message(&path, tracking, confirmed)(went))
                    })
                    .unwrap_or_else(|silent| Err(GitOpError::Prose(silent)))
            }),
        )
    }

    fn discard_file(
        &mut self,
        hold: crate::worktree_ops::WorktreeOpGuard,
        driven: crate::engine::DrivenFolders,
        worktree_path: PathBuf,
        path: String,
        untracked: Option<bool>,
        check: crate::destructive::DestructiveCheck,
    ) -> EventReaction {
        let confirmed = crate::git::ConfirmedEntry::File;
        let ops = self.worktree_ops().clone();
        let target = worktree_path.join(&path);
        let op = crate::engine::status_op(crate::status_text![
            "Discarding the changes to ",
            q(path.clone()),
            "\u{2026}"
        ])
        .on_success(|message: &crate::status_text::StatusText| {
            crate::engine::Final::info(message.clone())
        })
        .on_failure(|error: &GitOpError| match error {
            GitOpError::Prose(prose) => crate::engine::Final::error(prose.clone()),
            GitOpError::Plain(error) => {
                crate::engine::Final::error(crate::git::failure_status("Discard failed", error))
            }
        });
        let key = op.key().to_string();
        self.spawn_changes_op(
            &worktree_path.clone(),
            "discard the changes",
            op,
            move |turn| {
                if let Some(refused) = driven.refusal_deleting(&target) {
                    return Err(GitOpError::Prose(refused.prose()));
                }
                let watch = check.clone();
                watch
                    .unless_silent(
                        crate::folder_wait::Doing::Discarding,
                        Some(key),
                        move || {
                            let _held = (hold, turn);
                            let tracking =
                                classify_discard_tracking(&worktree_path, &path, untracked)?;
                            let mut refused_prose = None;
                            let claim = std::cell::OnceCell::new();
                            let res = crate::git::discard_confirmed(
                                &worktree_path,
                                &path,
                                tracking,
                                Some(confirmed),
                                || {
                                    let cleared = if crate::engine::is_symlink(&target) {
                                        ops.claim_for_destructive_as(
                                            &target,
                                            std::time::Duration::ZERO,
                                            "a changes-pane delete",
                                        )
                                        .map_err(|reason| reason.prose("delete", &target))
                                        .and_then(
                                            |taken| {
                                                check.clear_prose(
                                                    &[claim.get_or_init(|| taken)],
                                                    "delete",
                                                )
                                            },
                                        )
                                    } else {
                                        Err(crate::prose::Prose::new()
                                            .text("dux did not delete ")
                                            .name(crate::home_path::shorten_home(&target))
                                            .text(": it was confirmed as a file."))
                                    };
                                    cleared.map_err(|prose| {
                                        let plain = prose.plain();
                                        refused_prose = Some(prose);
                                        crate::destructive::Refused(plain)
                                    })
                                },
                            );
                            if let Err(err) = res {
                                return Err(match refused_prose {
                                    Some(prose) => GitOpError::Prose(prose),
                                    None => GitOpError::from(err),
                                });
                            }
                            Ok(discard_message(&path, tracking, confirmed)(0))
                        },
                    )
                    .unwrap_or_else(|silent| Err(GitOpError::Prose(silent)))
            },
        )
    }
}

/// What a discard of `path` says once it is done, given how many files went.
fn discard_message(
    path: &str,
    tracking: FileTracking,
    confirmed: crate::git::ConfirmedEntry,
) -> impl Fn(usize) -> crate::status_text::StatusText + Send + 'static {
    let path = path.to_string();
    move |went| match confirmed {
        crate::git::ConfirmedEntry::Repository => crate::status_text![
            "Deleted ",
            q(format!("{path}/")),
            ", a repository of its own, with its history."
        ],
        crate::git::ConfirmedEntry::Folder { .. } => crate::status_text![
            "Deleted the untracked files in ",
            q(format!("{path}/")),
            format!(
                " ({}); files the repository ignores and repositories of their own inside it \
                 are kept.",
                crate::model::count_words(went, "file", "files")
            )
        ],
        crate::git::ConfirmedEntry::File if tracking == FileTracking::Untracked => {
            crate::status_text!["Deleted untracked file ", q(path.clone()), "."]
        }
        crate::git::ConfirmedEntry::File => crate::status_text![
            "Discarded unstaged changes to ",
            q(path.clone()),
            ". Staged changes, if any, are kept."
        ],
    }
}

/// What a client asked of the macro list or the global environment.
#[derive(Clone, Debug, PartialEq)]
pub enum ConfigSetChange {
    /// Replace the whole list, refused with [`crate::wire::StaleSet::Macros`] when
    /// it has moved since the [`crate::wire::macros_version`] in `read_at`.
    ReplaceMacros {
        /// The whole new list.
        macros: crate::config::MacrosConfig,
        /// The list version the client read, or `None` to replace whatever is
        /// there.
        read_at: Option<String>,
    },
    /// Add one macro, or replace it in place; every other macro stays as it is.
    SetMacro {
        /// The macro's name.
        name: String,
        /// What it types and where it is offered.
        entry: crate::config::MacroEntry,
    },
    /// Remove one macro; an unknown name is an error.
    RemoveMacro {
        /// The macro to remove.
        name: String,
    },
    /// Replace the whole table, with the same `read_at` rule. Its variables
    /// are not checked here, nor when a configuration reload deferred it: the
    /// engine checks the ones [`crate::wire::WireCommand::PersistGlobalEnv`]
    /// adds or changes when it takes that command, before this change is made.
    ReplaceEnv {
        /// The whole new table.
        env: std::collections::BTreeMap<String, String>,
        /// The table version the client read, or `None` to replace whatever is
        /// there.
        read_at: Option<String>,
    },
    /// Set one variable; every other stays as it is.
    SetEnvVar {
        /// The variable's name.
        name: String,
        /// Its value.
        value: String,
    },
    /// Remove one variable; an unknown name is an error.
    RemoveEnvVar {
        /// The variable to remove.
        name: String,
    },
}

/// The whole set a [`ConfigSetChange`] resolves to, saved by the handler of the
/// whole-set command it stands for.
enum ConfigSetSave {
    /// Saved as [`Command::UpdateMacros`] saves it.
    Macros(crate::config::MacrosConfig),
    /// Saved as [`Command::PersistGlobalEnv`] saves it.
    Env(std::collections::BTreeMap<String, String>),
}

impl Engine {
    /// Single dispatch point for every engine-affecting operation, whether it
    /// came from a key event or off the wire.
    ///
    /// # Errors
    ///
    /// When the command is refused, or when carrying it out fails; the error is
    /// the sentence the surfaces show.
    pub fn apply(&mut self, command: Command) -> anyhow::Result<EventReaction> {
        let _quiet = crate::folder_wait::ask_nothing();
        // Count every command taken, deferred ones included: the reader only
        // asks whether anything happened this iteration.
        self.command_applies = self.command_applies.wrapping_add(1);
        // Refused while a change another surface follows holds what this one
        // would change. Checked only: a command has no record to hold with.
        self.check_command(&command)?;
        // Refused while another device drives a row it would change.
        self.admit_command_row_change(&command)?;
        // Refused while somebody else is attached to what it would end, and held
        // against new attachments until the change ends.
        let reservation = self.guard_command(&command)?;
        let status_key = match &command {
            Command::PersistProject {
                status_op_id: Some(key),
                ..
            } => Some(key.clone()),
            _ => None,
        };
        // Whether the engine put the command off behind a reload: it has not
        // run, and only the drain's own dispatch can answer under a key.
        let deferred_before = self.deferred_commands.len();
        let applied = self.apply_admitted(command);
        let deferred = self.deferred_commands.len() != deferred_before;
        // A launch reports back under its tab only once its worker started: a
        // launch refused before anything ran never reports, so its reservation
        // must end with this call rather than wait out the spinner's ceiling.
        let launch_key = match &applied {
            Ok(EventReaction::DispatchAgentLaunchView(view)) if view.launched => {
                Some(crate::operations::launch_binding_key(view.tab_id.as_str()))
            }
            _ => None,
        };
        if let Some(reservation) = reservation {
            // A command that failed, or that the engine put off, never answers
            // under its status key, so it must not hold the reservation until
            // some final that is never coming.
            let key = if applied.is_ok() && !deferred {
                status_key.or(launch_key).or_else(|| {
                    applied
                        .as_ref()
                        .ok()
                        .and_then(crate::wire::wire_status_from_reaction)
                        .filter(|status| {
                            crate::statusline::StatusTone::from_wire(&status.tone)
                                == crate::statusline::StatusTone::Busy
                        })
                        .and_then(|status| status.key)
                })
            } else {
                None
            };
            if let Some(key) = key {
                reservation.until_final(&key);
            }
        }
        applied
    }

    /// [`Self::apply`] once the command is admitted and guarded.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per Command variant, each handing the variant's fields to the code that carries it out"
    )]
    fn apply_admitted(&mut self, command: Command) -> anyhow::Result<EventReaction> {
        // While a config reload barrier is open, hold any config-mutating
        // command until the reload lands, so it re-applies against the fresh
        // config instead of racing it.
        if self.reloading && Self::is_config_mutating(&command) {
            self.deferred_commands.push(command);
            self.deferred_policies.push(self.dispatch_policy.clone());
            self.deferred_operations
                .push(self.operation_in_dispatch.clone());
            return Ok(EventReaction::Nothing);
        }
        match command {
            Command::FinishDeleteSession {
                session_id,
                removal,
                update_status,
            } => {
                let Some(outcome) = self.finish_delete_session(&session_id)? else {
                    return Ok(EventReaction::Nothing);
                };
                Ok(EventReaction::FinishDeleteSessionView(Box::new(
                    FinishDeleteSessionView {
                        session_id,
                        outcome,
                        removal,
                        update_status,
                    },
                )))
            }
            Command::BeginDeleteSession {
                session_id,
                delete_worktree,
                delete_branch,
                branches,
                delete_folder,
            } => {
                let worktree = if delete_worktree {
                    crate::engine::WorktreeOnDelete::Remove
                } else {
                    crate::engine::WorktreeOnDelete::Keep
                };
                let request = crate::branch_history::BranchAnswersWire::to_request(
                    branches.as_ref(),
                    delete_branch,
                )
                .map_err(|reason| anyhow::anyhow!("The agent was not deleted: {reason}."))?;
                let folder = crate::engine::FolderOnDelete::from_answer(delete_folder);
                let outcome =
                    self.begin_delete_session_full(&session_id, worktree, &request, folder);
                Ok(EventReaction::BeginDeleteSessionView(Box::new(
                    BeginDeleteSessionView {
                        session_id,
                        outcome,
                        asked_by: crate::engine::DeleteAskedBy::OtherSurface,
                        scope: self.current_origin.clone(),
                    },
                )))
            }
            Command::PersistProject {
                action,
                status_op_id,
            } => self.apply_project_persistence(*action, status_op_id),

            Command::CloneProject {
                url,
                path,
                agent_name,
                random_name,
                pull_request,
                add_existing,
                review_copy,
            } => {
                let request = crate::clone_project::CloneRequest {
                    url,
                    path,
                    agent_name,
                    random_name,
                    pull_request,
                    add_existing,
                    review_copy,
                };
                Ok(EventReaction::Status(
                    match self
                        .begin_clone_project(&request, super::clone::CloneAskedBy::OtherSurface)
                    {
                        Ok(busy) => busy,
                        Err(refused) => StatusUpdate::error(refused),
                    },
                ))
            }

            Command::RemoveProject {
                project_id,
                project_name,
            } => self.remove_project_keep_worktrees(&project_id, &project_name),

            Command::DeleteProject {
                project_id,
                project_name,
            } => Ok(self.delete_project_with_worktrees(&project_id, &project_name)),

            Command::DispatchCreateAgentRequest {
                request,
                busy_message,
                term_size,
            } => Ok(self.apply_dispatch_create_agent(request, busy_message, term_size)),

            Command::DispatchAgentLaunch { request } => {
                Ok(self.apply_dispatch_agent_launch(request))
            }

            Command::StageFile {
                worktree_path,
                path,
            } => self.apply_stage_file(worktree_path, path),

            Command::UnstageFile {
                worktree_path,
                path,
            } => self.apply_unstage_file(worktree_path, path),

            Command::DiscardFileLive {
                worktree_path,
                path,
            } => self.discard(worktree_path, path, None, crate::git::ConfirmedEntry::File),

            Command::DiscardFile {
                worktree_path,
                path,
                is_untracked,
                confirmed,
            } => self.discard(worktree_path, path, Some(is_untracked), confirmed),

            Command::CommitChanges {
                worktree_path,
                message,
                success_message,
            } => Ok(self.apply_commit_changes(worktree_path, message, success_message)),

            Command::Push { worktree_path } => Ok(self.apply_push(&worktree_path)),

            Command::Pull {
                repo_path,
                target,
                busy_message,
                already_running_message,
            } => Ok(self.dispatch_pull(repo_path, target, busy_message, already_running_message)),

            Command::OpenPath { path, target } => Ok(self.apply_open_path(path, &target)),

            Command::ToggleAgentAutoReopen {
                session_id,
                branch_name,
                new_enabled,
            } => {
                let reopen = if new_enabled {
                    crate::model::AutoReopen::Enabled
                } else {
                    crate::model::AutoReopen::Disabled
                };
                self.apply_toggle_agent_auto_reopen(&session_id, &branch_name, reopen)
            }

            Command::DeleteTerminal { terminal_id, force } => {
                Ok(self.apply_delete_terminal(terminal_id, force.into()))
            }

            Command::DeleteTerminalRow { row_id, force } => {
                self.apply_delete_terminal_row(&row_id, force.into())
            }

            Command::PersistGlobalEnv { env } => Ok(self.apply_persist_global_env(env)),

            Command::ReloadConfig => Ok(self.apply_reload_config()),

            Command::RecoverConfig => Ok(self.apply_recover_config()),

            Command::ReorderAgents { session_ids } => self
                .reorder_agents(&session_ids)
                .map(|()| EventReaction::Nothing),

            Command::ReorderProjects { project_ids } => self
                .reorder_projects(&project_ids)
                .map(|()| EventReaction::Nothing),

            Command::ReorderTerminals { terminal_ids } => self
                .reorder_terminals(&terminal_ids)
                .map(|()| EventReaction::Nothing),

            Command::PlaceTerminalInList {
                terminal_id,
                after_agent,
            } => self
                .checked_place_terminal_in_list(&terminal_id, after_agent)
                .map(|()| EventReaction::Nothing),

            Command::ReorderTerminalRowTabs {
                row_id,
                terminal_ids,
            } => self
                .reorder_terminal_row_tabs(&row_id, &terminal_ids)
                .map(|()| EventReaction::Nothing),

            Command::ReorderAgentTabs {
                session_id,
                tab_ids,
            } => self
                .reorder_agent_tabs(&session_id, &tab_ids)
                .map(|()| EventReaction::Nothing),

            Command::ChangeConfigSet(change) => self.apply_config_set_change(change),

            Command::UpdateMacros { macros } => Ok(self.apply_update_macros(macros)),

            Command::WatchChangedFiles { session_id } => {
                // Resolving and setting the watch runs no git, so it is cheap on
                // the actor thread; `ChangedFilesReady` path-checks the worktree
                // and drops a stale result.
                if let Some(worktree) = self.set_watched_session(session_id.as_deref()) {
                    self.spawn_changed_files_refresh(worktree);
                }
                Ok(EventReaction::Nothing)
            }
        }
    }

    /// [`Command::ToggleAgentAutoReopen`]: persist the choice first, so a
    /// failed write leaves memory showing the still-true value.
    fn apply_toggle_agent_auto_reopen(
        &mut self,
        session_id: &str,
        branch_name: &str,
        reopen: crate::model::AutoReopen,
    ) -> anyhow::Result<EventReaction> {
        let enabled = reopen == crate::model::AutoReopen::Enabled;
        if let Some(current) = self.sessions.iter_mut().find(|c| c.id == session_id) {
            // Persist first so a DB failure leaves in-memory state
            // untouched and the UI keeps showing the still-true value.
            let mut candidate = current.clone();
            candidate.auto_reopen_enabled = enabled;
            candidate.updated_at = chrono::Utc::now();
            self.session_store.upsert_session(&candidate)?;
            *current = candidate;
        } else {
            self.session_store
                .set_auto_reopen_enabled(session_id, reopen)?;
        }
        Ok(EventReaction::Status(StatusUpdate::info(
            crate::status_text![
                format!(
                    "Startup auto-reopen {} for agent ",
                    if enabled { "enabled" } else { "disabled" }
                ),
                q(branch_name),
                "."
            ],
        )))
    }

    /// [`Command::StageFile`]: stage one file off the engine thread, holding
    /// the worktree while git runs.
    fn apply_stage_file(
        &mut self,
        worktree_path: PathBuf,
        path: String,
    ) -> anyhow::Result<EventReaction> {
        let hold = self.hold_for_git_change(&worktree_path, "stage the file")?;
        let staged = path.clone();
        let op =
            crate::engine::status_op(crate::status_text!["Staging ", q(path.clone()), "\u{2026}"])
                .on_success(move |report: &crate::git::StageReport| {
                    if report.left_anything_out() {
                        crate::engine::Final::info(crate::status_text![
                            "Staged ",
                            q(staged.clone()),
                            format!(
                                " without the repositories inside it: left out {}, which staging \
                         would record as links to repositories, not as files.",
                                report.left_out_words()
                            )
                        ])
                    } else {
                        crate::engine::Final::clear()
                    }
                })
                .on_failure(git_change_failed("stage", &path));
        Ok(
            self.spawn_changes_op(&worktree_path.clone(), "stage the file", op, move |_turn| {
                let _hold = hold;
                crate::git::stage_with_report(&worktree_path, &[path]).map_err(GitOpError::from)
            }),
        )
    }

    /// [`Command::UnstageFile`]: unstage one file off the engine thread,
    /// holding the worktree while git runs.
    fn apply_unstage_file(
        &mut self,
        worktree_path: PathBuf,
        path: String,
    ) -> anyhow::Result<EventReaction> {
        let hold = self.hold_for_git_change(&worktree_path, "unstage the file")?;
        let op = crate::engine::status_op(crate::status_text![
            "Unstaging ",
            q(path.clone()),
            "\u{2026}"
        ])
        .on_success(|(): &()| crate::engine::Final::clear())
        .on_failure(git_change_failed("unstage", &path));
        Ok(self.spawn_changes_op(
            &worktree_path.clone(),
            "unstage the file",
            op,
            move |_turn| {
                let _hold = hold;
                crate::git::unstage_file(&worktree_path, &path).map_err(GitOpError::from)
            },
        ))
    }

    /// [`Command::DeleteTerminal`]: close a terminal gracefully, sending it
    /// SIGTERM and leaving the reaper to force-kill it after the grace; a
    /// terminal already closing is force-stopped with `force` and left otherwise.
    fn apply_delete_terminal(
        &mut self,
        terminal_id: String,
        on: crate::engine::OnClosing,
    ) -> EventReaction {
        if let Some(status) = self.close_closing(&terminal_id, on) {
            return EventReaction::Status(status);
        }
        let view = EventReaction::DeleteTerminalView(Box::new(DeleteTerminalView {
            terminal_id: terminal_id.clone(),
        }));
        let close_seq = self.next_close_seq();
        let Some(label) = self.begin_person_close_terminal(&terminal_id, close_seq) else {
            return view;
        };
        let busy = self.begin_pending_close(
            crate::engine::close_pty_status_key(&terminal_id),
            [terminal_id],
            crate::engine::closing::ClosedThing::Terminal { label },
        );
        EventReaction::Multi(vec![EventReaction::Status(busy.status()), view])
    }

    /// [`Command::DeleteTerminalRow`]: close every live tab of the row gracefully,
    /// as [`Self::apply_delete_terminal`] closes one, with one status for all of
    /// them; the tabs already closing are force-stopped with `force`.
    fn apply_delete_terminal_row(
        &mut self,
        row_id: &str,
        on: crate::engine::OnClosing,
    ) -> anyhow::Result<EventReaction> {
        let Some(row) = self.terminal_rows.get(row_id) else {
            return Err(crate::answer::Refused::unknown(
                crate::answer::Subject::TerminalRow,
                "That terminal is no longer open, so there is nothing of it to close.",
            )
            .into());
        };
        let (live, closing): (Vec<String>, Vec<String>) = row
            .tabs
            .iter()
            .cloned()
            .partition(|tab| self.companion_terminals.contains_key(tab));
        let name = self.terminal_row_name(row_id);
        let mut reactions = Vec::new();
        if !live.is_empty() {
            let close_seq = self.next_close_seq();
            for terminal_id in &live {
                self.begin_person_close_terminal(terminal_id, close_seq);
            }
            reactions.push(EventReaction::Status(
                self.begin_pending_close(
                    crate::engine::close_terminal_row_status_key(row_id),
                    live.iter().cloned(),
                    crate::engine::closing::ClosedThing::TerminalRow {
                        name,
                        tabs: live.len(),
                    },
                )
                .status(),
            ));
        }
        // Without force the tabs already closing are left as they are, and a row
        // with nothing live left says so once.
        let answering = match (on, live.is_empty()) {
            (crate::engine::OnClosing::ForceStop, _) => closing.as_slice(),
            (crate::engine::OnClosing::Leave, true) => &closing[..closing.len().min(1)],
            (crate::engine::OnClosing::Leave, false) => &[],
        };
        for terminal_id in answering {
            if let Some(status) = self.close_closing(terminal_id, on) {
                reactions.push(EventReaction::Status(status));
            }
        }
        reactions.extend(live.into_iter().map(|terminal_id| {
            EventReaction::DeleteTerminalView(Box::new(DeleteTerminalView { terminal_id }))
        }));
        Ok(EventReaction::Multi(reactions))
    }

    /// Why a create may not start, before anything of it is minted: another
    /// create is running, or its project is being deleted.
    fn create_agent_refusal(
        &self,
        request: &CreateAgentRequest,
    ) -> Option<(crate::wire::NotMade, StatusUpdate)> {
        // Pre-check the in-flight guard before minting the op, so a rejected
        // dispatch cannot leak an unresolved op into `pending_create_ops`.
        if self.is_in_flight(&InFlightKey::CreateAgent) {
            return Some((
                crate::wire::NotMade::CreateInFlight {
                    operation: self.operations.create_guard_record(),
                },
                StatusUpdate::error(crate::operations::CREATE_IN_FLIGHT_REFUSAL),
            ));
        }
        // A fork copies its source's folder, which dux reads only while it is in reach.
        if let CreateAgentRequest::ForkSession { source_session, .. } = request
            && let Some(refusal) = self.directory_out_of_reach_prose(&source_session.id)
        {
            return Some((crate::wire::NotMade::Refused, StatusUpdate::error(refusal)));
        }
        // A project being deleted takes no new agents: the deletion
        // has already decided which agents it removes.
        let project_id = request.project_id()?;
        if !self.project_is_being_deleted(project_id) {
            return None;
        }
        let name = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .map_or_else(|| project_id.to_string(), |project| project.name.clone());
        Some((
            crate::wire::NotMade::Refused,
            StatusUpdate::error(crate::status_text![
                "Project ",
                q(name),
                " is being deleted, so dux did not create an agent in it."
            ]),
        ))
    }

    /// The request's project, and a fork's source agent, as they are now: a
    /// request built before a provider save, reload or project change creates
    /// what is in force.
    fn refresh_create_request(&self, request: &mut CreateAgentRequest) {
        use crate::worker::CreateAgentRequest as Request;
        match request {
            Request::NewProject { project, .. }
            | Request::PullRequest { project, .. }
            | Request::ExistingManagedWorktree { project, .. }
            | Request::ExternalWorktree { project, .. } => {
                self.refresh_project(project);
            }
            Request::ForkSession {
                project,
                source_session,
                ..
            } => {
                self.refresh_project(project);
                if let Some(current) = self.session_by_id(&source_session.id) {
                    **source_session = current.clone();
                }
            }
            Request::Standalone { .. } | Request::StandaloneInNewFolder { .. } => {}
        }
    }

    fn refresh_project(&self, project: &mut crate::model::Project) {
        if let Some(current) = self.projects.iter().find(|p| p.id == project.id) {
            *project = current.clone();
        }
    }

    /// A create in the person's own worktree refuses one an agent works in or
    /// that is another project's checkout, so it is handed every agent and
    /// project as they are now.
    fn fill_external_worktree_neighbours(&self, request: &mut CreateAgentRequest) {
        if let crate::worker::CreateAgentRequest::ExternalWorktree {
            agents, projects, ..
        } = request
        {
            agents.clone_from(&self.sessions);
            projects.clone_from(&self.projects);
        }
    }

    /// A pull request create tells a branch an agent holds from one anything
    /// else holds, so it is handed the project's agents as they are now.
    fn fill_pull_request_agents(&self, request: &mut CreateAgentRequest) {
        if let crate::worker::CreateAgentRequest::PullRequest {
            project, agents, ..
        } = request
        {
            *agents = self
                .sessions
                .iter()
                .filter(|session| session.project_id() == Some(project.id.as_str()))
                .filter_map(|session| {
                    Some(crate::worker::AgentAtWorktree {
                        name: session.display_label(),
                        worktree_path: PathBuf::from(session.managed_worktree()?),
                    })
                })
                .collect();
        }
    }

    /// The resume start a create asks for: adopting a worktree dux made must
    /// continue the conversation already in that folder, so it asks the engine's
    /// one resume decision for a resume. Every other create starts fresh, an
    /// agent in the person's own worktree included: a conversation there is the
    /// person's, which they may still have open outside dux.
    pub(crate) fn create_resume_start(
        &self,
        request: &CreateAgentRequest,
    ) -> crate::model::ConversationStart {
        use crate::model::ConversationStart;
        use crate::worker::CreateAgentRequest as Request;
        let (project, worktree_path, branch_name) = match request {
            Request::ExistingManagedWorktree {
                project,
                worktree_path,
                branch_name,
                ..
            } => (project, worktree_path, branch_name),
            Request::ExternalWorktree { .. }
            | Request::NewProject { .. }
            | Request::PullRequest { .. }
            | Request::ForkSession { .. }
            | Request::Standalone { .. }
            | Request::StandaloneInNewFolder { .. } => return ConversationStart::Fresh,
        };
        let resolved = crate::config::resolve_provider(&self.config, &project.default_provider);
        // A provider dux had to replace has no conversation in that folder, and
        // the create launches it without resume for the same reason.
        if resolved.replaced.is_some() {
            return ConversationStart::Fresh;
        }
        let session = crate::agent_job::adopted_worktree_session(
            project,
            resolved.provider.clone(),
            branch_name,
            worktree_path,
        );
        self.tab_resume_decision(
            &session,
            session.slot_tab_id(),
            &resolved.provider,
            ConversationStart::Resume,
            crate::engine::ResumeStart::Required,
        )
        .conversation_start()
    }

    /// [`Command::DispatchCreateAgentRequest`]: mint the create op and start the
    /// create worker, unless a create is already running.
    fn apply_dispatch_create_agent(
        &mut self,
        mut request: Box<CreateAgentRequest>,
        busy_message: crate::status_text::StatusText,
        term_size: (u16, u16),
    ) -> EventReaction {
        if let Some((declined, refusal)) = self.create_agent_refusal(&request) {
            self.declined = Some(declined);
            return EventReaction::Status(refusal);
        }
        // Before the engine records anything of the create, so a refusal leaves none.
        #[cfg(any(test, feature = "test-support"))]
        let in_test_folders: Vec<crate::test_scratch::BackgroundGit> = request
            .git_folders(&self.paths.worktrees_root)
            .into_iter()
            .map(|folder| crate::test_scratch::admit_background_git(folder, "a create-agent job"))
            .collect();
        // An agent created on an existing folder (an adopted worktree or the
        // user's own folder) holds it until its launch lands, so a removal
        // waits or keeps it; a new worktree is held from inside the job.
        let existing_worktree = match request.as_ref() {
            crate::worker::CreateAgentRequest::ExistingManagedWorktree {
                worktree_path, ..
            }
            | crate::worker::CreateAgentRequest::ExternalWorktree { worktree_path, .. } => {
                Some(worktree_path.clone())
            }
            crate::worker::CreateAgentRequest::Standalone { folder, .. } => Some(folder.clone()),
            // `StandaloneInNewFolder`: the folder does not exist yet; the job
            // creates it and refuses one that is already there.
            _ => None,
        };
        // A pull request create tells a branch an agent holds from one anything
        // else holds, so it needs the project's agents as they are now.
        self.refresh_create_request(&mut request);
        self.fill_pull_request_agents(&mut request);
        self.fill_external_worktree_neighbours(&mut request);
        // Mint the shared create-agent `HandlerStatusOp`: its opaque id
        // correlates the dispatch busy, every progress re-emit and the final.
        // A clone's first agent: a failure also says what the clone did.
        let cloned = match request.as_ref() {
            crate::worker::CreateAgentRequest::NewProject { cloned, .. }
            | crate::worker::CreateAgentRequest::PullRequest { cloned, .. } => cloned.clone(),
            _ => None,
        };
        let op = crate::engine::status_op(busy_message)
            .resolve_in_handler(move |o: &crate::engine::CreateLaunchOutcome| {
                create_launch_final(o, cloned.as_ref())
            })
            // Stamp the originating connection so the busy, progress and final
            // reach only it.
            .with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        // Checked and held in one step, under the registry's lock: a folder
        // being removed, deleted or moved refuses the create.
        if let Some(path) = &existing_worktree
            && let Err(refused) = self.worktree_ops().hold_as(
                crate::worktree_ops::HoldOwner::CreateOp(op_id.clone()),
                path,
                crate::worktree_ops::WorktreeOpKind::CreateAgent,
            )
        {
            // A folder being removed goes for good; a destructive edit in it ends.
            self.declined = Some(match refused.by {
                None => crate::wire::NotMade::Refused,
                Some(_) => crate::wire::NotMade::InTheWay,
            });
            return EventReaction::Status(StatusUpdate::error(
                refused.sentence("create an agent there"),
            ));
        }
        // Surface this create's op id to a synchronous `apply_wire` caller,
        // which reads `WireCommandOutcome.created_op_id`; cleared every time.
        self.last_created_op_id = Some(op_id.clone());
        let op_id_for_job = op_id.clone();
        let op_id_panic = op_id.clone();
        let pending = op.pending_status();
        self.pending_create_ops.insert(op_id.clone(), op);
        self.note_create_started(
            &op_id,
            request.project_id(),
            request.branches_a_failure_deletes(),
        );
        let paths = self.paths.clone();
        let config = self.config.clone();
        let identity = self.resolved_identity();
        let resume_start = self.create_resume_start(&request);
        let registry = crate::agent_job::CreateJobRegistries {
            processes: self.process_registry.clone(),
            worktrees: self.worktree_ops().clone(),
            moves: self.checkout_move_guard(),
        };
        let reaction = self.spawn_command_worker(
            CommandWorkerSpec {
                label: "create-agent".into(),
                in_flight_key: Some(InFlightKey::CreateAgent),
                busy_status: Some(pending),
                already_running_status: Some(StatusUpdate::error(
                    crate::operations::CREATE_IN_FLIGHT_REFUSAL,
                )),
                panic_event: Some(create_worker_panic_event(&request, op_id_panic)),
            },
            move |tx| {
                #[cfg(any(test, feature = "test-support"))]
                let _in_test_folders = in_test_folders;
                crate::agent_job::run_create_agent_job(
                    *request,
                    paths,
                    &config,
                    &tx,
                    term_size,
                    op_id_for_job,
                    identity,
                    registry,
                    resume_start,
                );
            },
        );
        // A worker that never started cleared the in-flight key; the
        // create's own bookkeeping goes with it.
        if self.is_in_flight(&InFlightKey::CreateAgent) {
            self.operations.set_create_guard(&op_id);
        } else {
            self.note_create_finished(&op_id);
        }
        reaction
    }

    /// Why a tab's launch may not start: the agent is being deleted, its folder
    /// is being removed, a working-copy recreate is restarting the tab, or the
    /// tab is already launching or running.
    fn launch_refusal(&self, request: &AgentLaunchRequest) -> Option<StatusUpdate> {
        let branch_name = request.session.display_label();
        let session_id = request.session.id.as_str();
        let tab_id = &request.tab_id;
        // Every launch path funnels through this command, so one check here
        // covers them all, including a transient DB failure that leaves the
        // session in `closing_sessions`.
        if self.closing_sessions.contains(session_id) {
            // Log the refusal even when a caller ignores the returned view's
            // `launched` flag.
            crate::logger::warn(&format!(
                "refused to launch tab \"{tab_id}\" for agent \"{branch_name}\": session \"{session_id}\" is being deleted"
            ));
            return Some(StatusUpdate::error(crate::status_text![
                "Agent ",
                q(branch_name),
                " is being deleted and cannot be launched."
            ]));
        }
        // Nothing new may start in a folder a removal has claimed: another
        // agent sharing it, a standalone agent in it.
        if let Some(refused) = self
            .worktree_ops()
            .removal_refusal(request.session.directory())
        {
            let refusal = refused.sentence("start this agent there");
            crate::logger::warn(&format!(
                "refused to launch tab \"{tab_id}\" for agent \"{branch_name}\": its folder is being removed"
            ));
            return Some(StatusUpdate::error(refusal));
        }
        // Nothing starts in a worktree dux cannot confirm it made. A gone folder
        // is the launch's own to look at again, as it may be back.
        if let Some(refusal) = self.worktree_unconfirmed_prose(session_id) {
            crate::logger::warn(&format!(
                "refused to launch tab \"{tab_id}\" for agent \"{branch_name}\": dux cannot confirm \
                 the folder at its worktree is the one it made"
            ));
            return Some(StatusUpdate::error(refusal));
        }
        // A tab a working-copy recreate is about to start again is the
        // restart's to start; a launch now would race it.
        if let Some(refusal) = self.restart_launch_refusal(tab_id) {
            crate::logger::info(&format!(
                "refused to launch tab \"{tab_id}\" for agent \"{branch_name}\": a working-copy recreate is restarting it"
            ));
            return Some(StatusUpdate::info(refusal));
        }
        // Pre-check in-flight so the View carries the exact "already
        // launching" message regardless of the primitive's generic
        // already-running fallback.
        if self.is_in_flight(&InFlightKey::AgentLaunch(tab_id.clone())) {
            return Some(StatusUpdate::info(crate::status_text![
                "Agent ",
                q(branch_name),
                " is already launching."
            ]));
        }
        // A live process already holds this tab, and launching over it would
        // displace the entry in `providers`, whose drop SIGKILLs the child. A
        // non-live client is at end of input or reaped, so a dead tab relaunches.
        if let Some(client) = self.providers.get(tab_id)
            && client.is_live()
        {
            let pid = client
                .child_process_id()
                .map_or_else(|| "unknown".to_string(), |pid| pid.to_string());
            crate::logger::warn(&format!(
                "refused to launch tab \"{tab_id}\" for agent \"{branch_name}\": \
                 process {pid} is already running in it"
            ));
            return Some(StatusUpdate::info(crate::status_text![
                "This tab of agent ",
                q(branch_name),
                " is already running. Stop it before starting it again."
            ]));
        }
        None
    }

    /// The sentence for a startup reopen decided to start a new conversation because another
    /// agent in the folder is the reason; startup reopens are otherwise silent.
    fn startup_fresh_note(&self, request: &AgentLaunchRequest) -> Option<crate::prose::Prose> {
        if !Self::is_startup_fresh_start(request) {
            return None;
        }
        let note = self.shared_folder_fresh_note(
            &request.session,
            &request.tab_id,
            &request.provider,
            crate::model::ConversationStart::Resume,
            super::ResumeStart::Eligible,
        )?;
        Some(Self::startup_fresh_sentence(request, note))
    }

    fn is_startup_fresh_start(request: &AgentLaunchRequest) -> bool {
        matches!(
            request.kind,
            crate::worker::AgentLaunchKind::StartupAutoReopen
        ) && !request.resume
    }

    fn startup_fresh_sentence(
        request: &AgentLaunchRequest,
        note: crate::prose::Prose,
    ) -> crate::prose::Prose {
        crate::prose::Prose::new()
            .text("Reopened agent ")
            .quoted(request.session.display_label())
            .text(" at startup.")
            .then(note)
    }

    /// Say, for a startup reopen of `request` that started new, `note` on the
    /// folder neighbour that is why.
    pub(super) fn say_startup_fresh_note(
        &mut self,
        request: &AgentLaunchRequest,
        note: crate::prose::Prose,
    ) {
        if Self::is_startup_fresh_start(request) {
            self.say_startup_note(&request.tab_id, Self::startup_fresh_sentence(request, note));
        }
    }

    /// Keep `sentence`, about the startup reopen of `tab_id`, until a surface shows it.
    fn say_startup_note(&mut self, tab_id: &crate::ids::TabId, sentence: crate::prose::Prose) {
        // Kept until a surface shows it: several reopens at startup each
        // have their own, and no browser may be open yet.
        self.say_once(
            &format!(
                "{}{tab_id}",
                super::conversations::REOPENED_NEW_NOTICE_PREFIX
            ),
            super::conversations::SaidMark::Elsewhere,
            sentence,
        );
    }

    /// `view`, of a launch on its way, keeping the note a startup reopen earned.
    fn launch_dispatched(
        &mut self,
        tab_id: &crate::ids::TabId,
        view: DispatchAgentLaunchView,
        startup_note: Option<crate::prose::Prose>,
    ) -> EventReaction {
        // A launch is on its way, so the previous run's verdict stops
        // counting. A refusal leaves the verdict standing: nothing ran.
        self.clear_tab_run_failure(tab_id);
        if let Some(sentence) = startup_note {
            self.say_startup_note(tab_id, sentence);
        }
        EventReaction::DispatchAgentLaunchView(Box::new(view))
    }

    /// A dispatch whose launch does not begin: the tab's card says why, and so
    /// does `status`.
    fn launch_not_begun(
        &mut self,
        view: DispatchAgentLaunchView,
        ending: crate::tab_verdict::TabRunEnding,
        status: super::StatusUpdate,
    ) -> EventReaction {
        self.mark_tab_run_failed(TabIdRef::new(&view.tab_id), ending, Vec::new());
        EventReaction::DispatchAgentLaunchView(Box::new(DispatchAgentLaunchView {
            launched: false,
            status: Some(status),
            ..view
        }))
    }

    /// [`Command::DispatchAgentLaunch`]: start one tab's launch worker, refusing
    /// an agent that is being deleted.
    fn apply_dispatch_agent_launch(&mut self, request: Box<AgentLaunchRequest>) -> EventReaction {
        let session_id = request.session.id.clone();
        // The in-flight launch lock is keyed by tab id, one per tab, so two
        // tabs of one session can launch concurrently.
        let tab_id = request.tab_id.clone();
        // The View is a surface payload, so it carries the id as a plain
        // string; the engine's decisions keep the typed form.
        let launched = DispatchAgentLaunchView {
            session_id: session_id.clone(),
            tab_id: tab_id.as_str().to_string(),
            launched: true,
            failed: false,
            status: None,
        };
        if let Some(status) = self.launch_refusal(&request) {
            return EventReaction::DispatchAgentLaunchView(Box::new(DispatchAgentLaunchView {
                launched: false,
                status: Some(status),
                ..launched
            }));
        }
        let request = match self.prepare_conversation(request) {
            super::conversations::Prepared::Go(request) => request,
            super::conversations::Prepared::Parked => {
                return EventReaction::DispatchAgentLaunchView(Box::new(launched));
            }
            super::conversations::Prepared::Blocked(blocked) => {
                let status = super::StatusUpdate::warning(blocked.sentence());
                let ending = crate::tab_verdict::TabRunEnding::ConversationBlocked { blocked };
                return self.launch_not_begun(launched, ending, status);
            }
            super::conversations::Prepared::RecordNotSaved(sentence) => {
                let ending = crate::tab_verdict::TabRunEnding::LaunchFailed {
                    error: sentence.plain(),
                };
                let status = super::StatusUpdate::error(sentence);
                // dux's own failure, not a refusal of the launch.
                let failed = DispatchAgentLaunchView {
                    failed: true,
                    ..launched
                };
                return self.launch_not_begun(failed, ending, status);
            }
        };
        // Worded from the start as decided, after any wait for it.
        let startup_note = self.startup_fresh_note(&request);
        // The same provider of the same agent still shutting down: the new CLI
        // waits rather than sharing the worktree and conversation with it.
        let predecessors = self.terminating_predecessors(&session_id, &request.provider);
        // An environment that cannot be resolved fails the launch the way a
        // spawn that cannot start does, so the tab keeps its reason.
        let env_refusal = self.launch_env_refusal(&request.session);
        // Clone for the panic event closure before the job closure consumes
        // `request`.
        let panic_request = (*request).clone();
        let gate = self.spawn_gate();
        let reaction = self.spawn_command_worker(
            CommandWorkerSpec {
                label: format!("agent-launch:{tab_id}"),
                in_flight_key: Some(InFlightKey::AgentLaunch(tab_id.clone())),
                busy_status: None, // View variant carries the user-facing status
                already_running_status: None, // handled by the pre-check above
                panic_event: Some(Box::new(move |reason| {
                    WorkerEvent::AgentLaunchFailed(Box::new(AgentLaunchFailedData {
                        request: panic_request,
                        message: format!("Agent-launch worker panicked: {reason}").into(),
                    }))
                })),
            },
            move |tx| {
                if let Some(message) = env_refusal {
                    let _ = tx.send(WorkerEvent::AgentLaunchFailed(Box::new(
                        AgentLaunchFailedData {
                            request: *request,
                            message,
                        },
                    )));
                    return;
                }
                if let Err(message) = wait_for_predecessors(&predecessors, &request, &tx) {
                    let _ = tx.send(WorkerEvent::AgentLaunchFailed(Box::new(
                        AgentLaunchFailedData {
                            request: *request,
                            message,
                        },
                    )));
                    return;
                }
                crate::agent_job::run_agent_launch_job(*request, &tx, &gate);
            },
        );
        // Wrap the primitive's return into the View variant so App
        // callers keep a single pattern-match shape.
        match reaction {
            EventReaction::Nothing => self.launch_dispatched(&tab_id, launched, startup_note),
            // The launch already in flight was refused above, so a status here
            // is a worker thread that could not start.
            EventReaction::Status(status) => {
                EventReaction::DispatchAgentLaunchView(Box::new(DispatchAgentLaunchView {
                    launched: false,
                    failed: true,
                    status: Some(status),
                    ..launched
                }))
            }
            other => other,
        }
    }

    /// [`Command::CommitChanges`]: commit the staged changes off the engine
    /// thread, holding the worktree for the commit's duration.
    fn apply_commit_changes(
        &mut self,
        worktree_path: PathBuf,
        message: String,
        success_message: String,
    ) -> EventReaction {
        // Held for the commit's own duration, so a removal already waiting sees
        // it and a removal that has begun refuses it.
        let hold = match self
            .worktree_ops()
            .hold(&worktree_path, crate::worktree_ops::WorktreeOpKind::Commit)
        {
            Ok(hold) => hold,
            Err(refused) => {
                return EventReaction::Status(StatusUpdate::error(
                    refused.sentence("commit in it"),
                ));
            }
        };
        let op = crate::engine::status_op("Committing the staged changes\u{2026}")
            .on_success(move |(): &()| crate::engine::Final::info(success_message.clone()))
            // Commit failures leave the index and typed message intact, so
            // recovery stays inside the UI.
            .on_failure(|error: &crate::status_text::StatusText| {
                crate::engine::Final::error(error.clone())
            });
        self.spawn_changes_op(&worktree_path.clone(), "commit", op, move |_turn| {
            let _hold = hold;
            match crate::git::commit_preflight(&worktree_path, &message) {
                crate::git::CommitPreflight::EmptyMessage => {
                    return Err(COMMIT_EMPTY_MESSAGE.into());
                }
                crate::git::CommitPreflight::NothingStaged => {
                    return Err(COMMIT_NOTHING_STAGED.into());
                }
                crate::git::CommitPreflight::Ready => {}
            }
            crate::git::commit(&worktree_path, &message)
                .map(|_| ())
                .map_err(|e| crate::git::failure_status("Commit failed", &e))
        })
    }

    /// [`Command::Push`]: push the worktree's branch off the engine thread.
    fn apply_push(&mut self, worktree_path: &std::path::Path) -> EventReaction {
        let op = crate::engine::status_op("Pushing to remote\u{2026}")
            .on_success(|(): &()| {
                crate::engine::Final::info(
                    "Pushed to remote successfully. Your changes are now available to collaborators.",
                )
            })
            .on_failure(|error: &crate::status_text::StatusText| {
                crate::engine::Final::error(error.clone())
            });
        // The push holds its worktree until git is done with it, so a removal
        // that begins meanwhile waits, and one already begun takes no push.
        let hold = match self
            .worktree_ops()
            .hold(worktree_path, crate::worktree_ops::WorktreeOpKind::Push)
        {
            Ok(hold) => hold,
            Err(refused) => {
                self.declined = Some(crate::wire::NotMade::InTheWay);
                return EventReaction::Status(StatusUpdate::error(
                    refused.sentence("push from it"),
                ));
            }
        };
        let wt = worktree_path.to_path_buf();
        let timeout = self.config.git.network_timeout();
        let rule = self.remote_rule_at(worktree_path);
        let check = self.git_check_at(worktree_path, "push");
        self.spawn_status_op(op, move || {
            let _hold = hold;
            if let Some(check) = check? {
                check.confirm("push")?;
            }
            crate::git::push_with(&wt, timeout, crate::git::StartedBy::User, rule)
                .map(|_| ())
                .map_err(|e| crate::git::failure_status("Push to remote failed", &e))
        })
    }

    /// [`Command::OpenPath`]: open a path with the system opener off the engine
    /// thread.
    fn apply_open_path(&mut self, path: PathBuf, target: &str) -> EventReaction {
        let display = path.display().to_string();
        let t_ok = target.to_string();
        let t_err = target.to_string();
        let op = crate::engine::status_op(crate::status_text![
            format!("Opening {}: ", target),
            n(display)
        ])
        .on_success(move |(): &()| crate::engine::Final::info(format!("Opened {t_ok}.")))
        .on_failure(move |e: &String| {
            crate::engine::Final::error(format!("Could not open {t_err}: {e}"))
        });
        self.spawn_status_op(op, move || {
            crate::startup::open_path(&path).map_err(|err| format!("{err:#}"))
        })
    }

    /// [`Command::PersistGlobalEnv`]: save the global environment, restoring the
    /// previous one when the write fails.
    fn apply_persist_global_env(
        &mut self,
        env: std::collections::BTreeMap<String, String>,
    ) -> EventReaction {
        // Memory takes the variables only once they are written.
        let mut candidate = self.config.clone();
        candidate.env = env;
        match self.save_config_waited(candidate.clone(), "the global environment variables") {
            crate::engine::WaitedSave::Saved => self.config.env = candidate.env,
            crate::engine::WaitedSave::NotSaved(e) => {
                self.declined = Some(crate::wire::NotMade::Failed);
                return EventReaction::Status(StatusUpdate::error(not_saved_sentence(
                    "The global environment variables were",
                    &e,
                )));
            }
            crate::engine::WaitedSave::InTheWay(refusal) => {
                self.declined = Some(crate::wire::NotMade::InTheWay);
                return EventReaction::Status(StatusUpdate::error(refusal.to_string()));
            }
            crate::engine::WaitedSave::StillWriting(busy) => {
                return EventReaction::Status(busy);
            }
        }
        let msg = if self.config.env.is_empty() {
            "Global environment variables cleared.".to_string()
        } else {
            saved_global_env_message(self.config.env.len())
        };
        EventReaction::Status(StatusUpdate::info(msg))
    }

    /// [`Command::ReloadConfig`]: start a config reload, or queue one behind the
    /// reload already running.
    fn apply_reload_config(&mut self) -> EventReaction {
        // Reject a reentrant reload: a second would drop the live guard and
        // resume the writer mid-reload. A reload asked for during one joins the
        // deferred commands, and any number collapse into one follow-up.
        if self.reloading {
            self.reload_origin
                .reload_asked(crate::engine::reload_origin::ReloadSlot::AfterTheRunningOne);
            if !self
                .deferred_commands
                .iter()
                .any(|c| matches!(c, Command::ReloadConfig))
            {
                self.deferred_commands.push(Command::ReloadConfig);
                self.deferred_operations.push(None);
                self.deferred_policies.push(None);
            }
            // A client waiting on this one follows the reload that
            // reads the file after the one running.
            if let Some(id) = &self.operation_in_dispatch {
                self.operations
                    .await_reload(id, crate::engine::ReloadSlot::AfterTheRunningOne);
            }
            return EventReaction::Status(StatusUpdate::info(
                "A config reload is already running; another runs right after it, so \
                 the latest config.toml is the one that applies.",
            ));
        }
        // The reload's worker writes the projects config.toml lists into the
        // session database, so it must not read the file between a project
        // change's database write and that change's own write to the file.
        if self.project_writes_in_flight > 0 {
            self.reload_origin.hold_for_project_writes();
            if let Some(id) = &self.operation_in_dispatch {
                self.operations
                    .await_reload(id, crate::engine::ReloadSlot::Now);
            }
            return EventReaction::Nothing;
        }
        self.reload_origin.held_reload_joins();
        self.reload_origin
            .reload_asked(crate::engine::reload_origin::ReloadSlot::Now);
        // Open the reload barrier: quiesce the writer so no queued save races
        // the reload, mark `reloading`, and start the surface's worker. An
        // unacknowledged pause means no barrier, so abort and let the caller retry.
        let guard = self.config_writer.quiesce();
        if !guard.is_acknowledged() {
            // The reload that was to start never will, so the waiting clients
            // are told so.
            self.operations.fail_reload(
                "Config writer is busy; please retry.",
                std::time::Instant::now(),
            );
            self.declined = Some(crate::wire::NotMade::InTheWay);
            return EventReaction::Status(StatusUpdate::error(
                "Config writer is busy; please retry.",
            ));
        }
        self.reloading = true;
        self.reload_guard = Some(guard);
        self.reloaded_projects = Some(crate::engine::ReloadProjects {
            at_start: self.projects.clone(),
            built: None,
            silent: Vec::new(),
        });
        if let Some(id) = &self.operation_in_dispatch {
            self.operations
                .await_reload(id, crate::engine::ReloadSlot::Now);
        }
        self.surface
            .reload(self.paths.clone(), self.worker_tx.clone());
        EventReaction::Nothing
    }

    /// Start the reload held for project writes once none is being written
    /// and the last one's change has been saved to `config.toml`. A refusal is
    /// posted, since no command waits on this call.
    pub(crate) fn start_reload_held_for_project_writes(&mut self) {
        if !self.reload_origin.waits_for_project_writes()
            || self.project_writes_in_flight > 0
            || self.reloading
        {
            return;
        }
        let in_dispatch = self.operation_in_dispatch.take();
        let reaction = self.reload_after_own_config_write(Self::apply_reload_config);
        self.operation_in_dispatch = in_dispatch;
        if let EventReaction::Status(status) = reaction {
            self.post_status(status);
        }
    }

    /// [`Command::RecoverConfig`]: overwrite a corrupt config file with the
    /// running config, keeping the file's own `[server.auth]` when it reads.
    fn apply_recover_config(&mut self) -> EventReaction {
        // Reject recovery while a reload barrier is open: the reload
        // holds the writer quiesce, and a second quiesce would resume
        // the writer mid-reload when its guard dropped.
        if self.reloading {
            return EventReaction::Status(StatusUpdate::info(
                "A config reload is in progress; try recovering again in a moment.",
            ));
        }
        // Overwrite a corrupt on-disk config with a fresh render of the
        // in-memory config, quiescing the writer so a queued save cannot clobber it.
        let guard = self.config_writer.quiesce();
        if !guard.is_acknowledged() {
            // The writer never confirmed the pause, so a direct write would race
            // it. Abort and let the caller retry.
            return EventReaction::Status(StatusUpdate::error(
                "Config writer is busy; please retry.",
            ));
        }
        // The running config may be older than the file's [server.auth], so the
        // file's own section is kept whenever it reads, inside the write lock.
        let running = self.config.clone();
        let surface = &self.surface;
        let outcome =
            crate::config_write::replace_config_file(&self.paths.config_path, |current| {
                let mut recovered = running.clone();
                // A missing file holds no newer password than the
                // running one: nothing to explain.
                let auth_note = match current.map(crate::config::auth_section_of) {
                    None => None,
                    // The file has no password but the running dux has one:
                    // keep it, so recovering does not quietly turn the login off.
                    Some(Ok(mut auth))
                        if !auth.has_password() && running.server.auth.has_password() =>
                    {
                        auth.password_hash
                            .clone_from(&running.server.auth.password_hash);
                        recovered.server.auth = auth;
                        Some(Some(recover_kept_password_note()))
                    }
                    Some(Ok(auth)) => {
                        recovered.server.auth = auth;
                        Some(None)
                    }
                    Some(Err(problem)) => Some(Some(recover_unreadable_auth_note(
                        &recovered.server.auth,
                        problem.reason(),
                    ))),
                };
                Ok((surface.recover_render(&recovered), auth_note))
            });
        match outcome {
            Ok(auth_note) => EventReaction::Status(match auth_note {
                None => {
                    StatusUpdate::info("Restored the last working configuration to config.toml.")
                }
                Some(None) => StatusUpdate::info(
                    "Restored the last working configuration to config.toml. Its \
                     [server.auth] was kept as the file had it.",
                ),
                Some(Some(note)) => StatusUpdate::warning(crate::status_text![
                    "Restored the last working configuration to config.toml. ",
                    note
                ]),
            }),
            Err(e) => EventReaction::Status(StatusUpdate::error(format!(
                "Couldn't restore the last working configuration: {e:#}"
            ))),
        }
    }

    /// [`Command::UpdateMacros`]: save the new macros, which memory takes only
    /// once they are written.
    fn apply_update_macros(&mut self, macros: crate::config::MacrosConfig) -> EventReaction {
        let count = macros.entries.len();
        let mut candidate = self.config.clone();
        candidate.macros = macros;
        match self.save_config_waited(candidate.clone(), "the macros") {
            crate::engine::WaitedSave::Saved => self.config.macros = candidate.macros,
            crate::engine::WaitedSave::NotSaved(e) => {
                self.declined = Some(crate::wire::NotMade::Failed);
                return EventReaction::Status(StatusUpdate::error(not_saved_sentence(
                    "The macros were",
                    &e,
                )));
            }
            crate::engine::WaitedSave::InTheWay(refusal) => {
                self.declined = Some(crate::wire::NotMade::InTheWay);
                return EventReaction::Status(StatusUpdate::error(refusal.to_string()));
            }
            // Memory takes them once the write lands, so no other save writes them first.
            crate::engine::WaitedSave::StillWriting(busy) => {
                return EventReaction::Status(busy);
            }
        }
        let msg = if count == 0 {
            "All macros removed. The macro list is now empty.".to_string()
        } else {
            saved_macros_message(count)
        };
        EventReaction::Status(StatusUpdate::info(msg))
    }

    /// Resolve a [`ConfigSetChange`] against the config as it is now and save the
    /// result through the whole-set command, answering about the one entry.
    fn apply_config_set_change(
        &mut self,
        change: ConfigSetChange,
    ) -> anyhow::Result<EventReaction> {
        use crate::wire::{StaleSet, global_env_version, macros_version};
        let (save, done) = match change {
            ConfigSetChange::ReplaceMacros { macros, read_at } => {
                if read_at.is_some_and(|read| read != macros_version(&self.config.macros)) {
                    return Err(StaleSet::Macros.into());
                }
                (ConfigSetSave::Macros(macros), None)
            }
            ConfigSetChange::ReplaceEnv { env, read_at } => {
                if read_at.is_some_and(|read| read != global_env_version(&self.config.env)) {
                    return Err(StaleSet::GlobalEnv.into());
                }
                (ConfigSetSave::Env(env), None)
            }
            ConfigSetChange::SetMacro { name, entry } => {
                let mut macros = self.config.macros.clone();
                match macros.entries.get_mut(&name) {
                    Some(existing) => *existing = entry,
                    None => {
                        macros.entries.insert(name.clone(), entry);
                    }
                }
                (
                    ConfigSetSave::Macros(macros),
                    Some(crate::status_text!["Saved macro ", q(name), "."]),
                )
            }
            ConfigSetChange::RemoveMacro { name } => {
                let mut macros = self.config.macros.clone();
                if macros.entries.shift_remove(&name).is_none() {
                    return Err(crate::answer::Refused::unknown(
                        crate::answer::Subject::Macro,
                        // quote-ok: a macro name is not a listed kind of name.
                        format!("unknown macro \"{name}\""),
                    )
                    .into());
                }
                (
                    ConfigSetSave::Macros(macros),
                    Some(crate::status_text!["Removed macro ", q(name), "."]),
                )
            }
            ConfigSetChange::SetEnvVar { name, value } => {
                let mut env = self.config.env.clone();
                env.insert(name.clone(), value);
                (
                    ConfigSetSave::Env(env),
                    Some(crate::status_text![
                        "Saved global environment variable ",
                        q(name),
                        ". New agents and terminals receive it unless a project overrides it."
                    ]),
                )
            }
            ConfigSetChange::RemoveEnvVar { name } => {
                let mut env = self.config.env.clone();
                if env.remove(&name).is_none() {
                    return Err(crate::config_resources::unknown_env_var(&name).into());
                }
                // A name that is no variable name may be a token pasted
                // where a name goes, so the status does not repeat it.
                let done = if crate::config::is_valid_env_name(&name) {
                    crate::status_text!["Removed global environment variable ", q(name), "."]
                } else {
                    crate::status_text![
                        "Removed a global environment variable whose name is not a variable \
                         name, so it is not shown."
                    ]
                };
                (ConfigSetSave::Env(env), Some(done))
            }
        };
        // The whole-set save's own handler, called directly: the change was
        // admitted once already, as itself.
        let reaction = match save {
            ConfigSetSave::Macros(macros) => self.apply_update_macros(macros),
            ConfigSetSave::Env(env) => self.apply_persist_global_env(env),
        };
        Ok(match (done, reaction) {
            (Some(done), EventReaction::Status(status))
                if status.tone == crate::statusline::StatusTone::Info =>
            {
                EventReaction::Status(StatusUpdate::info(done))
            }
            (_, reaction) => reaction,
        })
    }

    fn dispatch_pull(
        &mut self,
        repo_path: PathBuf,
        target: PullTarget,
        busy_message: crate::status_text::StatusText,
        already_running_message: crate::status_text::StatusText,
    ) -> EventReaction {
        // The pull's check of what git would remove runs on its worker.
        let _engine_thread = crate::engine::destructive_guard::engine_thread();
        let repo_key = repo_path.to_string_lossy().into_owned();
        // A project pull switches the folder to its base first, so it shares the
        // folder's lock with the other operators that switch it; a session pull
        // keeps its own per-worktree key.
        let in_flight_key = match &target {
            PullTarget::Project { project_name, .. } => {
                if let Some(running) = self.project_folder_action(&repo_key) {
                    self.declined = Some(crate::wire::NotMade::InTheWay);
                    return EventReaction::Status(StatusUpdate::warning(
                        crate::engine::project_folder_busy_message(project_name, running),
                    ));
                }
                // Taken (and released on a failed spawn) by the worker
                // primitive, which is why this is not `begin_project_folder_action`.
                InFlightKey::ProjectFolder {
                    path: repo_key.clone(),
                    action: crate::engine::ProjectFolderAction::Pull,
                }
            }
            PullTarget::Session => InFlightKey::Pull(repo_key.clone()),
        };
        // A session pull holds its worktree until its completion lands, so a
        // removal that begins meanwhile waits; one already begun takes no pull.
        let already_running = self.is_in_flight(&in_flight_key);
        if matches!(target, PullTarget::Session)
            && !already_running
            && let Err(refused) = self.hold_path_for_in_flight(
                &in_flight_key,
                &repo_path,
                crate::worktree_ops::WorktreeOpKind::Pull,
            )
        {
            self.declined = Some(crate::wire::NotMade::InTheWay);
            return EventReaction::Status(StatusUpdate::warning(refused.sentence("pull into it")));
        }
        // The worker below answers a pull already running with its
        // already-running status and starts nothing.
        if already_running {
            self.declined = Some(self.declined_behind(&in_flight_key));
        } else if matches!(target, PullTarget::Session) {
            self.hold_on_dispatched_record(&in_flight_key);
        }
        let repo_key_for_panic = repo_key.clone();
        let target_for_panic = target.clone();
        let op = match &target {
            PullTarget::Project { project_name, .. } => {
                project_refresh_status_op(busy_message, project_name)
            }
            PullTarget::Session => session_pull_status_op(busy_message),
        };
        let pending = op.pending_status();
        let panic_key = op.key().to_string();
        let origin = self.current_origin.clone();
        let origin_for_panic = origin.clone();
        let guard = self.checkout_move_guard();
        let timeout = self.config.git.network_timeout();
        let rule = self.remote_rule_at(&repo_path);
        let check = match &target {
            PullTarget::Project { .. } => Ok(None),
            PullTarget::Session => self.git_check_at(&repo_path, "pull"),
        };
        self.spawn_command_worker(
            CommandWorkerSpec {
                label: format!("pull:{repo_key}"),
                in_flight_key: Some(in_flight_key),
                busy_status: Some(pending),
                already_running_status: Some(StatusUpdate::warning(already_running_message)),
                panic_event: Some(Box::new(move |reason| WorkerEvent::PullCompleted {
                    repo_path: repo_key_for_panic,
                    target: target_for_panic,
                    result: Err(format!("Pull worker panicked: {reason}")),
                    status: crate::engine::ResolvedFinal::error(
                        panic_key,
                        format!("Pull worker panicked: {reason}"),
                    )
                    .with_scope(origin_for_panic.clone()),
                })),
            },
            move |tx| {
                let result = match &target {
                    PullTarget::Project { leading_branch, .. } => {
                        run_project_refresh(&repo_path, leading_branch.clone(), &guard, timeout)
                    }
                    PullTarget::Session => {
                        run_session_pull(&repo_path, check, &guard, timeout, rule)
                    }
                };
                let status = op.resolve(&result).with_scope(origin.clone());
                let result = result.map_err(|error| format!("{error:#}"));
                let _ = tx.send(WorkerEvent::PullCompleted {
                    repo_path: repo_key,
                    target,
                    result,
                    status,
                });
            },
        )
    }

    /// Why a change is declined behind the running one that holds `key`:
    /// naming that change's record when one holds the key.
    fn declined_behind(&self, key: &InFlightKey) -> crate::wire::NotMade {
        match self.operations.holder_of(key) {
            Some(holder) => crate::wire::NotMade::HeldBy {
                operation: holder.id,
            },
            None => crate::wire::NotMade::InTheWay,
        }
    }

    /// Hold `key` on the record of the change being dispatched, when it has
    /// one, so a change declined behind it can name that record.
    fn hold_on_dispatched_record(&self, key: &InFlightKey) {
        if let Some(record) = &self.operation_in_dispatch {
            self.operations
                .hold(record, &crate::operations::Hold::exclusive(key.clone()));
        }
    }

    fn remove_project_keep_worktrees(
        &mut self,
        project_id: &str,
        project_name: &str,
    ) -> anyhow::Result<EventReaction> {
        if self.project_has_pending_deletion(project_id) {
            self.declined = Some(crate::wire::NotMade::InTheWay);
            return Ok(EventReaction::Status(StatusUpdate::error(
                crate::status_text![
                    "An agent in ",
                    q(project_name),
                    " is still being removed. Try again in a moment."
                ],
            )));
        }
        // Removing the project removes its agents' records, so an agent still
        // coming up in it would come up with no record behind it.
        if self.project_has_launching_tab(project_id) {
            self.declined = Some(crate::wire::NotMade::InTheWay);
            return Ok(EventReaction::Status(StatusUpdate::error(
                crate::status_text![
                    "Cannot remove project ",
                    q(project_name),
                    " while an agent tab is still launching. Wait a moment, then try again."
                ],
            )));
        }
        if self.project_has_create_in_flight(project_id) {
            self.declined = Some(crate::wire::NotMade::InTheWay);
            return Ok(EventReaction::Status(StatusUpdate::error(
                crate::status_text![
                    "Cannot remove project ",
                    q(project_name),
                    " while an agent is being created in it. \
                 Wait for the create to finish, then try again."
                ],
            )));
        }
        let was_real = self.projects.iter().any(|project| project.id == project_id);
        let removed = self
            .session_store
            .remove_project_records(project_id)
            .map_err(crate::answer::Failed)?;
        // What became of each worktree, decided here: kept on disk.
        let kept: Vec<crate::operations::OperationPart> = self
            .sessions
            .iter()
            .filter(|session| removed.contains(&session.id))
            .filter_map(crate::engine::removal::kept_worktree_part)
            .collect();
        self.note_operation(
            None,
            &crate::operations::OperationNotes {
                parts: kept,
                ..Default::default()
            },
        );
        for session_id in &removed {
            self.finish_delete_session_memory(session_id);
        }
        self.remove_project_from_runtime(project_id);
        let detail = crate::engine::removal::removed_agents_detail(removed.len());
        let removed_status = StatusUpdate::info(crate::status_text![
            "Removed project ",
            q(project_name),
            format!("{}. Worktrees were kept on disk.", detail)
        ]);
        if !was_real {
            return Ok(EventReaction::Status(removed_status));
        }
        match self.persist_project_change(
            crate::engine::ProjectChange::Removed(project_id),
            crate::status_text!["the removal of project ", q(project_name)],
        ) {
            crate::engine::ProjectSave::Saved => Ok(EventReaction::Status(removed_status)),
            crate::engine::ProjectSave::NotSaved(error) => {
                self.declined = Some(crate::wire::NotMade::HalfSaved);
                Ok(EventReaction::Status(StatusUpdate::error(
                    crate::status_text![
                        "Removed ",
                        q(project_name),
                        format!(
                            "{} from dux, but updating config.toml failed: \
                     {}. The project may reappear on restart. Check the file is writable.",
                            detail, error
                        )
                    ],
                )))
            }
            crate::engine::ProjectSave::StillWriting(busy) => Ok(EventReaction::Multi(vec![
                EventReaction::Status(removed_status),
                EventReaction::Status(busy),
            ])),
        }
    }

    fn project_has_pending_deletion(&self, project_id: &str) -> bool {
        self.sessions.iter().any(|session| {
            session.project_id() == Some(project_id) && self.pending_deletions.contains(&session.id)
        })
    }

    pub(crate) fn project_has_launching_tab(&self, project_id: &str) -> bool {
        self.sessions.iter().any(|session| {
            session.project_id() == Some(project_id)
                && self
                    .tab_ids_for_session(&session.id)
                    .iter()
                    .any(|tab_id| self.is_in_flight(&InFlightKey::AgentLaunch(tab_id.clone())))
        })
    }

    pub(crate) fn remove_project_from_runtime(&mut self, project_id: &str) {
        // No question about a worktree of a project dux no longer has can be
        // answered by stopping and deleting, so every surface stops asking it.
        self.settle_stop_programs(crate::folder_programs::Settled::Project(
            project_id.to_string(),
        ));
        self.begin_close_project_terminals(project_id);
        self.let_closing_terminals_of_project_go(project_id);
        self.forget_repository_of(project_id);
        self.projects.retain(|project| project.id != project_id);
        self.sync_missing_provider_warning();
    }

    /// Forget which repository dux learned is checked out at project
    /// `project_id`'s folder, as it is added or removed.
    pub(crate) fn forget_repository_of(&self, project_id: &str) {
        if let Some(project) = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
        {
            crate::known_repositories::forget(std::path::Path::new(&project.path));
        }
    }

    fn apply_project_persistence(
        &mut self,
        action: ProjectPersistenceAction,
        status_op_id: Option<String>,
    ) -> anyhow::Result<EventReaction> {
        if let ProjectPersistenceAction::UpdateDefaultProvider {
            provider: Some(provider),
            ..
        } = &action
        {
            self.require_configured_provider(provider)?;
        }
        match action {
            ProjectPersistenceAction::Add {
                project,
                status_message,
            } => self.add_project_inline(*project, status_message),
            action => {
                let project_id = super::late_config_save::action_project_id(&action).to_string();
                if self.late_config_saves.project_saving(&project_id) {
                    return Err(crate::wire::BusyRefusal(
                        crate::operations::project_change_still_saving(),
                    )
                    .into());
                }
                self.late_config_saves.project_save_started(&project_id);
                self.spawn_project_persistence(action, status_op_id);
                Ok(EventReaction::Nothing)
            }
        }
    }

    fn add_project_inline(
        &mut self,
        project: Project,
        status_message: crate::status_text::StatusText,
    ) -> anyhow::Result<EventReaction> {
        if let Some((project_id, project_name)) = self
            .projects
            .iter()
            .find(|existing| {
                crate::project_browser::known_path_key(&existing.path)
                    == crate::project_browser::known_path_key(&project.path)
            })
            .map(|existing| (existing.id.clone(), existing.name.clone()))
        {
            let message = crate::status_text![
                "Project at this path is already in the workspace as ",
                q(project_name),
                "; nothing new was added."
            ];
            return Ok(project_added_reaction(project, project_id, message));
        }

        // Held while the project is written: a folder removal waits for the add
        // and then sees the project; an add into a removal is refused.
        let _hold = match self.worktree_ops().hold(
            std::path::Path::new(&project.path),
            crate::worktree_ops::WorktreeOpKind::AddProject,
        ) {
            Ok(hold) => hold,
            Err(refused) => {
                return Ok(EventReaction::Status(StatusUpdate::error(
                    refused.sentence("add a project there"),
                )));
            }
        };
        self.session_store
            .upsert_project(&crate::config::ProjectConfig {
                id: project.id.clone(),
                path: project.path.clone(),
                name: Some(project.name.clone()),
                default_provider: project
                    .explicit_default_provider
                    .as_ref()
                    .map(|provider| provider.as_str().to_string()),
                leading_branch: project.leading_branch.clone(),
                auto_reopen_agents: project.auto_reopen_agents,
                startup_command: project.startup_command.clone(),
                env: project.env.clone(),
            })?;
        let project_id = project.id.clone();
        let previous_config_projects = self.config.projects.clone();
        self.projects.push(project.clone());
        self.forget_repository_of(&project_id);
        match self.persist_project_change(
            crate::engine::ProjectChange::Added(&project_id),
            crate::status_text!["project ", q(project.name.clone())],
        ) {
            crate::engine::ProjectSave::Saved => {
                Ok(project_added_reaction(project, project_id, status_message))
            }
            crate::engine::ProjectSave::NotSaved(error) => Ok(self.rollback_project_add(
                &project_id,
                previous_config_projects,
                &anyhow::anyhow!(error),
            )),
            // Kept for now; taken back out of the database if the write then fails.
            crate::engine::ProjectSave::StillWriting(busy) => Ok(EventReaction::Multi(vec![
                project_added_reaction(project, project_id, status_message),
                EventReaction::Status(busy),
            ])),
        }
    }

    fn rollback_project_add(
        &mut self,
        project_id: &str,
        previous_config_projects: Vec<crate::config::ProjectConfig>,
        config_error: &anyhow::Error,
    ) -> EventReaction {
        self.forget_repository_of(project_id);
        self.projects.retain(|project| project.id != project_id);
        self.config.projects = previous_config_projects;
        if let Err(database_error) = self.session_store.delete_project(project_id) {
            self.declined = Some(crate::wire::NotMade::HalfSaved);
            return EventReaction::Status(
                StatusUpdate::error(format!(
                    "Project add failed and couldn't be cleaned up, it may reappear on restart. \
                     Config error: {config_error:#}. DB cleanup error: {database_error:#}"
                ))
                .sticky(),
            );
        }
        self.declined = Some(crate::wire::NotMade::Failed);
        EventReaction::Status(StatusUpdate::error(format!(
            "Project add failed and was rolled back; config.toml could not be updated: \
             {config_error:#}"
        )))
    }

    /// Validate and apply a new global agent order. `session_ids` must be the
    /// complete set of sessions; the store is written first, then memory.
    fn reorder_agents(&mut self, session_ids: &[String]) -> anyhow::Result<()> {
        let current: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        if let Err(problem) = validate_reorder(&current, session_ids, "agent") {
            return Err(problem
                .refused_for_list("The agents changed while you were moving one; try again.")
                .into());
        }

        self.session_store
            .set_global_session_order(session_ids)
            .map_err(|error| {
                crate::answer::Failed(anyhow::anyhow!(
                    "dux could not save the new order of the agents, so nothing moved: \
                     {error:#}. Try again."
                ))
            })?;

        let new_pos: std::collections::HashMap<&str, usize> = session_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        reorder_in_place(&mut self.sessions, |s| new_pos.get(s.id.as_str()).copied());
        Ok(())
    }

    /// Validate and apply a new global order for every companion terminal.
    /// `terminal_ids` must be exactly the full set; each terminal's runtime
    /// `sort_order` is stamped to its index, with no storage write.
    fn reorder_terminals(&mut self, terminal_ids: &[String]) -> anyhow::Result<()> {
        let current: Vec<String> = self.companion_terminals.keys().cloned().collect();
        if let Err(problem) = validate_reorder(&current, terminal_ids, "terminal") {
            return Err(problem
                .refused_for_list("The terminals changed while you were moving one; try again.")
                .into());
        }

        for (index, id) in terminal_ids.iter().enumerate() {
            let sort_order = u64::try_from(index).expect("a terminal list index fits in u64");
            if let Some(terminal) = self.companion_terminals.get_mut(id) {
                terminal.sort_order = sort_order;
            }
        }
        // A terminal row takes the place of its tab that comes first in the
        // new order; the order of its tabs is its own and stays as it is.
        let first_place: std::collections::HashMap<&str, u64> = terminal_ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                (
                    id.as_str(),
                    u64::try_from(index).expect("a terminal list index fits in u64"),
                )
            })
            .collect();
        for (_, row) in self.terminal_rows.iter_mut() {
            if let Some(place) = row
                .tabs
                .iter()
                .filter_map(|tab| first_place.get(tab.as_str()))
                .min()
            {
                row.sort_order = *place;
            }
        }
        Ok(())
    }

    /// [`Command::ReorderTerminalRowTabs`]: validate the new order against the
    /// row's open tabs, then put them in it; a closing tab keeps its place.
    fn reorder_terminal_row_tabs(
        &mut self,
        row_id: &str,
        terminal_ids: &[String],
    ) -> anyhow::Result<()> {
        let open = |tab: &String| self.closing_state(tab).is_none();
        let open_slots: Vec<bool> = self
            .terminal_rows
            .get(row_id)
            .map_or_else(Vec::new, |row| row.tabs.iter().map(open).collect());
        let open_tabs: Vec<String> = self.terminal_rows.get(row_id).map_or_else(Vec::new, |row| {
            row.tabs.iter().filter(|tab| open(tab)).cloned().collect()
        });
        let Some(row) = self.terminal_rows.get_mut(row_id) else {
            return Err(crate::answer::Refused::unknown(
                crate::answer::Subject::TerminalRow,
                "That terminal is no longer open, so its tabs cannot be reordered.",
            )
            .into());
        };
        if let Err(problem) = validate_reorder(&open_tabs, terminal_ids, "tab") {
            return Err(problem
                .refused_for_list(
                    "The terminal's tabs changed while you were moving one; try again.",
                )
                .into());
        }
        let mut reordered = terminal_ids.iter();
        for (tab, is_open) in row.tabs.iter_mut().zip(open_slots) {
            if is_open && let Some(next) = reordered.next() {
                tab.clone_from(next);
            }
        }
        Ok(())
    }

    /// [`Command::PlaceTerminalInList`]: refuse what is not a list row, then
    /// place it.
    fn checked_place_terminal_in_list(
        &mut self,
        terminal_id: &str,
        after_agent: Option<String>,
    ) -> anyhow::Result<()> {
        let Some(terminal) = self.companion_terminals.get(terminal_id) else {
            return Err(crate::answer::Refused::unknown(
                crate::answer::Subject::Terminal,
                format!(
                    "Terminal {terminal_id} is no longer running, so it has no place in the list to move."
                ),
            )
            .into());
        };
        match terminal.owner.as_ref() {
            crate::model::TerminalOwnerRef::Session(_) => anyhow::bail!(
                "{} belongs to an agent and sits with that agent, not in the list, so it cannot be moved there.",
                terminal.label
            ),
            crate::model::TerminalOwnerRef::Project(_)
            | crate::model::TerminalOwnerRef::Standalone => {}
        }
        self.place_terminal_in_list(terminal_id, after_agent);
        Ok(())
    }

    /// Validate and apply a new tab order for one agent. See
    /// [`Command::ReorderAgentTabs`]. Memory moves only after the store write.
    fn reorder_agent_tabs(&mut self, session_id: &str, tab_ids: &[String]) -> anyhow::Result<()> {
        if !self.sessions.iter().any(|s| s.id == session_id) {
            return Err(unknown_agent_tabs(session_id));
        }
        let current: Vec<String> = self
            .ordered_tab_ids_for_session(SessionIdRef::new(session_id))
            .into_iter()
            .map(TabId::into_string)
            .collect();
        if let Err(problem) = validate_reorder(&current, tab_ids, "tab") {
            // A malformed order, or a strip that moved under the one that asked:
            // the reason is for the log; the sentence is for the person.
            crate::logger::warn(&format!(
                "refused a tab reorder for agent {session_id}: {problem}"
            ));
            return Err(problem
                .refused_for_list("The agent's tabs changed while you were moving one; try again.")
                .into());
        }
        if current == tab_ids {
            return Ok(());
        }

        self.session_store
            .set_tab_positions(session_id, tab_ids)
            .map_err(|error| tab_order_save_failure(&error))?;

        for (index, id) in tab_ids.iter().enumerate() {
            let position = i64::try_from(index).expect("a tab index fits in i64");
            if let Some(tab) = self.agent_tabs.get_mut(TabIdRef::new(id)) {
                tab.sort_order = position;
            } else {
                self.slot_tab_positions
                    .insert(session_id.to_string(), position);
            }
        }
        Ok(())
    }

    /// Validate and apply a new project order. See [`Command::ReorderProjects`].
    fn reorder_projects(&mut self, project_ids: &[String]) -> anyhow::Result<()> {
        let current: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
        validate_reorder(&current, project_ids, "project")?;

        self.session_store.reorder_projects(project_ids)?;

        let new_pos: std::collections::HashMap<&str, usize> = project_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        reorder_in_place(&mut self.projects, |p| new_pos.get(p.id.as_str()).copied());
        Ok(())
    }

    /// [`Self::reorder_projects`], refused as [`crate::wire::StaleOrder`] when
    /// the list is no longer the one the caller read.
    pub(crate) fn reorder_projects_expecting(
        &mut self,
        expected: &[String],
        project_ids: &[String],
    ) -> anyhow::Result<()> {
        let current: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
        if current != expected {
            anyhow::bail!(crate::wire::StaleOrder);
        }
        self.reorder_projects(project_ids)
    }

    /// [`Self::reorder_agent_tabs`], refused as [`crate::wire::StaleOrder`]
    /// when the strip is no longer the one the caller read.
    pub(crate) fn reorder_agent_tabs_expecting(
        &mut self,
        session_id: &str,
        expected: &[String],
        tab_ids: &[String],
    ) -> anyhow::Result<()> {
        if !self.sessions.iter().any(|s| s.id == session_id) {
            return Err(unknown_agent_tabs(session_id));
        }
        let current: Vec<String> = self
            .ordered_tab_ids_for_session(SessionIdRef::new(session_id))
            .into_iter()
            .map(TabId::into_string)
            .collect();
        // A repeated or empty order cannot be the order of any strip, so it is
        // told what is wrong with it even when the expected strip is stale.
        if let Err(problem) = validate_reorder(&current, tab_ids, "tab")
            && problem.is_malformed()
        {
            return Err(crate::answer::Refused::invalid(None, problem.to_string()).into());
        }
        if current != expected {
            anyhow::bail!(crate::wire::StaleOrder);
        }
        self.reorder_agent_tabs(session_id, tab_ids)
    }

    fn current_agent_sort_name(&self) -> String {
        crate::config_effective::agent_sort_name(crate::config_effective::effective_agent_sort(
            &self.config.ui.agent_sort,
        ))
        .to_string()
    }

    /// Whether every list the order was computed from is still the engine's.
    pub(crate) fn check_sidebar_order_is_current(
        &self,
        order: &crate::wire::SidebarOrder,
    ) -> anyhow::Result<()> {
        use crate::wire::StaleOrder;
        let sessions: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        let terminals: Vec<String> = self
            .terminal_views()
            .into_iter()
            .map(|terminal| terminal.id)
            .collect();
        if sessions != order.expected_session_ids
            || terminals != order.expected_terminal_ids
            || self.current_agent_sort_name() != order.expected_sort
        {
            anyhow::bail!(StaleOrder);
        }
        Ok(())
    }

    /// [`Command::ApplySidebarOrder`]'s one step: check that every list is still
    /// the one the command read, validate the whole new order, and only then
    /// apply it.
    pub(crate) fn apply_sidebar_order(
        &mut self,
        order: crate::wire::SidebarOrder,
    ) -> anyhow::Result<()> {
        use crate::model::TerminalOwnerRef;
        use crate::wire::StaleOrder;

        self.check_sidebar_order_is_current(&order)?;
        let current_sessions: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        let current_terminals: Vec<String> = self
            .terminal_views()
            .into_iter()
            .map(|terminal| terminal.id)
            .collect();
        let current_sort = self.current_agent_sort_name();
        if crate::config_effective::parse_agent_sort(&order.sort).is_none() {
            let known: Vec<&str> = crate::config_effective::AGENT_SORTS
                .iter()
                .map(|(name, _)| *name)
                .collect();
            anyhow::bail!(
                // quote-ok: a sort mode is not a listed kind of name.
                "There is no sidebar sort \"{}\". Choose one of: {}.",
                order.sort,
                known.join(", ")
            );
        }
        validate_reorder(&current_sessions, &order.session_ids, "agent")
            .map_err(|_| anyhow::Error::from(StaleOrder))?;
        validate_reorder(&current_terminals, &order.terminal_ids, "terminal")
            .map_err(|_| anyhow::Error::from(StaleOrder))?;

        let session_ids: std::collections::HashSet<&str> =
            current_sessions.iter().map(String::as_str).collect();
        for placement in &order.placements {
            let Some(terminal) = self.companion_terminals.get(&placement.terminal_id) else {
                anyhow::bail!(StaleOrder);
            };
            if matches!(terminal.owner.as_ref(), TerminalOwnerRef::Session(_)) {
                anyhow::bail!(StaleOrder);
            }
            if let Some(anchor) = &placement.after_agent
                && !session_ids.contains(anchor.as_str())
            {
                anyhow::bail!(StaleOrder);
            }
        }

        self.reorder_agents(&order.session_ids)?;
        self.reorder_terminals(&order.terminal_ids)?;
        for placement in order.placements {
            self.place_terminal_in_list(&placement.terminal_id, placement.after_agent);
        }
        if current_sort != order.sort {
            self.config.ui.agent_sort = order.sort;
            self.config_writer.save_lazy(self.config.clone());
        }
        Ok(())
    }
}

fn project_added_reaction(
    project: Project,
    project_id: String,
    status_message: crate::status_text::StatusText,
) -> EventReaction {
    EventReaction::ProjectPersistenceOutcome(Box::new(ProjectPersistenceOutcome {
        action: ProjectPersistenceAction::Add {
            project: Box::new(project),
            status_message: status_message.clone(),
        },
        view: ProjectPersistenceView::Added {
            project_id,
            status_message,
        },
        status_op_id: None,
    }))
}

/// The status line confirming a global environment save, counting the
/// variables and matching the pronoun that refers back to them.
fn saved_global_env_message(count: usize) -> String {
    let them = if count == 1 { "it" } else { "them" };
    format!(
        "Saved {}. New agents and terminals will receive {them} unless a project overrides \
         the same key.",
        count_of(count, "global environment variable")
    )
}

/// The status line confirming a macro save, counting the macros written.
fn saved_macros_message(count: usize) -> String {
    format!("Saved {}.", count_of(count, "macro"))
}

/// The status line of a save whose `config.toml` write failed: `what_were`
/// (such as "The macros were") were not saved, `why` says why, and nothing changed.
fn not_saved_sentence(what_were: &str, why: &str) -> String {
    let why = why.trim_end_matches('.');
    format!(
        "{what_were} not saved: {why}. Nothing changed; check that config.toml can be \
         written, then save again."
    )
}

/// The refusal of a tab reorder for agent `session_id`, which the engine does not know.
fn unknown_agent_tabs(session_id: &str) -> anyhow::Error {
    crate::answer::Refused::unknown(
        crate::answer::Subject::Session,
        format!("unknown agent {session_id}: its tabs cannot be reordered"),
    )
    .into()
}

/// Why a requested order is not the list dux holds.
#[derive(Debug)]
enum ReorderProblem {
    /// The order names the same id more than once.
    DuplicateIds { noun: &'static str },
    /// The order names no ids while the list has some.
    NoIds { noun: &'static str, expected: usize },
    /// The order is a real order of a different list.
    DifferentSet {
        noun: &'static str,
        expected: usize,
        got: usize,
    },
}

impl ReorderProblem {
    /// A repeated or empty order cannot be the order of any list, so it is
    /// malformed in itself rather than a sign that the list moved.
    fn is_malformed(&self) -> bool {
        matches!(
            self,
            ReorderProblem::DuplicateIds { .. } | ReorderProblem::NoIds { .. }
        )
    }

    /// The refusal a list reorder answers with: a malformed order is invalid,
    /// and one that is a real order of another list is changed.
    fn refused_for_list(&self, changed: &str) -> crate::answer::Refused {
        if self.is_malformed() {
            crate::answer::Refused::invalid(None, self.to_string())
        } else {
            crate::answer::Refused::changed(crate::answer::Subject::List, changed)
        }
    }
}

impl std::fmt::Display for ReorderProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReorderProblem::DuplicateIds { noun } => {
                write!(
                    f,
                    "Cannot reorder {noun}s: the new order contains duplicate ids."
                )
            }
            ReorderProblem::NoIds { noun, expected } => write!(
                f,
                "Cannot reorder {noun}s: the new order must list exactly the current {noun}s \
                 (expected {expected} ids, got 0)."
            ),
            ReorderProblem::DifferentSet {
                noun,
                expected,
                got,
            } => write!(
                f,
                "Cannot reorder {noun}s: the new order must list exactly the current {noun}s \
                 (expected {expected} ids, got {got})."
            ),
        }
    }
}

impl std::error::Error for ReorderProblem {}

/// Strict reorder validation: `requested` must be a permutation of `current`,
/// with no missing, extra or duplicate elements. `noun` names the entity.
fn validate_reorder(
    current: &[String],
    requested: &[String],
    noun: &'static str,
) -> Result<(), ReorderProblem> {
    use std::collections::HashSet;
    let current_set: HashSet<&str> = current.iter().map(String::as_str).collect();
    let requested_set: HashSet<&str> = requested.iter().map(String::as_str).collect();

    if requested.len() != requested_set.len() {
        return Err(ReorderProblem::DuplicateIds { noun });
    }
    if requested.is_empty() && !current.is_empty() {
        return Err(ReorderProblem::NoIds {
            noun,
            expected: current.len(),
        });
    }
    if requested_set != current_set {
        return Err(ReorderProblem::DifferentSet {
            noun,
            expected: current.len(),
            got: requested.len(),
        });
    }
    Ok(())
}

/// The failure of an agent's tab order the session database would not save.
/// Its records disagreeing about which tabs the agent has cannot be fixed by
/// sending the same order again, so that answer says what to do instead.
fn tab_order_save_failure(error: &anyhow::Error) -> crate::answer::Failed {
    if error
        .downcast_ref::<crate::storage::TabNotOfAgent>()
        .is_some()
    {
        return crate::answer::Failed(anyhow::anyhow!(
            "dux could not save the new order of the agent's tabs because its own records \
             disagree about which tabs the agent has, so nothing moved. Restart dux so it \
             reads the agent's tabs again."
        ));
    }
    let detail = format!("{error:#}");
    crate::answer::Failed(anyhow::anyhow!(
        "dux could not save the new order of the agent's tabs, so nothing moved: {detail}. \
         Try again."
    ))
}

/// Re-sort `items` so elements with a position are ordered by it among
/// themselves, while unpositioned elements keep their relative order.
fn reorder_in_place<T>(items: &mut Vec<T>, position: impl Fn(&T) -> Option<usize>) {
    // A stable sort of the original indices by (key, original_index), where the
    // key is the new position for positioned items and the original index for
    // the rest; writing back into the same slot sequence preserves the rest.
    let mut indices: Vec<usize> = (0..items.len()).collect();
    indices.sort_by(|&a, &b| {
        let ka = position(&items[a]).unwrap_or(a);
        let kb = position(&items[b]).unwrap_or(b);
        ka.cmp(&kb).then(a.cmp(&b))
    });

    // Move out every element, then re-collect in the sorted index order. Works
    // for non-Clone `T` (Project/AgentSession are not trivially copyable here).
    let mut taken: Vec<Option<T>> = items.drain(..).map(Some).collect();
    *items = indices
        .into_iter()
        .map(|i| taken[i].take().expect("each index visited once"))
        .collect();
}

/// Failure of a git changes-pane worker: structured prose from a typed refusal
/// (kept as segments so surfaces draw names as chips), or any other error, which
/// [`crate::git::failure_reason`] words.
#[derive(Debug)]
enum GitOpError {
    Prose(crate::prose::Prose),
    Plain(anyhow::Error),
}

impl std::fmt::Display for GitOpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Prose(prose) => f.write_str(&prose.plain()),
            Self::Plain(error) => write!(f, "{error:#}"),
        }
    }
}

fn classify_discard_tracking(
    worktree_path: &std::path::Path,
    path: &str,
    untracked: Option<bool>,
) -> Result<FileTracking, GitOpError> {
    let untracked = match untracked {
        Some(untracked) => untracked,
        None => crate::git::discard_classify(worktree_path, path)?,
    };
    Ok(if untracked {
        FileTracking::Untracked
    } else {
        FileTracking::Tracked
    })
}

impl From<crate::engine::FolderRefused> for GitOpError {
    fn from(refused: crate::engine::FolderRefused) -> Self {
        Self::Prose(refused.into_prose())
    }
}

impl From<anyhow::Error> for GitOpError {
    fn from(err: anyhow::Error) -> Self {
        if let Some(refusal) = err.downcast_ref::<crate::git::Refusal>() {
            Self::Prose(refusal.as_prose().clone())
        } else if let Some(classify) = err.downcast_ref::<crate::git::DiscardClassifyError>() {
            Self::Prose(classify.as_prose().clone())
        } else if let Some(segments) = crate::answer::reason_of(&err).segments {
            Self::Prose(crate::prose::Prose::from_segments(segments))
        } else {
            Self::Plain(err)
        }
    }
}

/// The failure final of a stage or unstage of `path`: a structured refusal's
/// own prose, or what could not be done and git's own reason.
fn git_change_failed(
    verb: &'static str,
    path: &str,
) -> impl Fn(&GitOpError) -> crate::engine::Final + Send + 'static {
    let path = path.to_string();
    move |error: &GitOpError| match error {
        GitOpError::Prose(prose) => crate::engine::Final::error(prose.clone()),
        GitOpError::Plain(error) => crate::engine::Final::error(crate::git::failure_status(
            crate::prose::Prose::new()
                .text(format!("Could not {verb} "))
                .quoted(path.clone()),
            error,
        )),
    }
}

/// The status op for a `PullTarget::Session` pull.
fn session_pull_status_op(
    busy_message: crate::status_text::StatusText,
) -> crate::engine::StatusOp<crate::worker::PullOutcome, anyhow::Error> {
    crate::engine::status_op(busy_message)
        .on_success(|_: &crate::worker::PullOutcome| {
            crate::engine::Final::info(
                "Pulled latest changes from remote successfully. Local branch is up to date.",
            )
        })
        .on_failure(|error: &anyhow::Error| {
            crate::engine::Final::error(crate::git::failure_status(
                "Pull from remote failed",
                error,
            ))
        })
}

/// A pull of the agent's branch in `repo_path`, under `rule`, once `check`
/// finds the folder still what the agent's verdict says; refused, as
/// [`Engine::git_check_at`] answers, in a folder no agent or project has.
fn run_session_pull(
    repo_path: &std::path::Path,
    check: Result<Option<crate::engine::FolderCheck>, crate::engine::FolderRefused>,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
    rule: crate::git::RemoteRule,
) -> anyhow::Result<PullOutcome> {
    if let Err(refused) =
        check.and_then(|check| check.map_or(Ok(()), |check| check.confirm("pull")))
    {
        return Err(anyhow::Error::new(crate::answer::Refused::prose(
            refused.into_prose(),
        )));
    }
    crate::git::pull_current_branch_with(
        repo_path,
        guard,
        timeout,
        crate::git::StartedBy::User,
        rule,
    )?;
    Ok(PullOutcome::Pulled {
        current_branch: None,
        default_warning: None,
    })
}

/// The tri-state status op for a `PullTarget::Project` refresh. A failure is a
/// warning: the refresh is best-effort and the project keeps working locally.
fn project_refresh_status_op(
    busy_message: crate::status_text::StatusText,
    project_name: &str,
) -> crate::engine::StatusOp<crate::worker::PullOutcome, anyhow::Error> {
    let pn_ok = project_name.to_string();
    let pn_err = project_name.to_string();
    crate::engine::status_op(busy_message)
        .on_success(move |outcome: &crate::worker::PullOutcome| match outcome {
            crate::worker::PullOutcome::Pulled { .. } => {
                crate::engine::Final::info(crate::status_text![
                    "Refreshed project ",
                    q(pn_ok),
                    ". Local branch is up to date with remote."
                ])
            }
            crate::worker::PullOutcome::NoOrigin { .. } => {
                crate::engine::Final::info(crate::status_text![
                    "Project ",
                    q(pn_ok),
                    " has no origin remote; nothing to pull. Local branch state refreshed."
                ])
            }
        })
        .on_failure(move |error: &anyhow::Error| {
            crate::engine::Final::warning(crate::status_text![
                "Could not refresh ",
                q(pn_err),
                " from origin: ",
                crate::git::failure_reason_chain(error),
                " Continuing from the local branch state."
            ])
        })
}

/// Body of the `PullTarget::Project` refresh worker. A dirty checkout never
/// gates the refresh: git refuses a fast-forward only when it would clobber a
/// locally edited file, which surfaces through the error path.
fn run_project_refresh(
    repo_path: &std::path::Path,
    leading_branch: Option<String>,
    guard: &crate::checkout_move::CheckoutMoveGuard,
    timeout: Option<std::time::Duration>,
) -> anyhow::Result<crate::worker::PullOutcome> {
    use crate::worker::PullOutcome;
    let leading_branch = match leading_branch {
        Some(branch) => branch,
        None => crate::git::current_branch_opt(repo_path).map(|opt_branch| {
            crate::project_browser::leading_branch_for_project(repo_path, opt_branch.as_deref())
        })?,
    };
    crate::git::switch_branch_if_needed(repo_path, &leading_branch, guard)?;
    if !crate::git::has_origin_remote(repo_path)? {
        // Nothing to pull, and that is fine; still re-read the current branch
        // so the sidebar stays fresh.
        let current_branch = crate::git::current_branch(repo_path).ok();
        return Ok(PullOutcome::NoOrigin {
            default_warning: default_warning_for(repo_path, current_branch.as_deref()),
            current_branch,
        });
    }
    crate::git::pull_branch(
        repo_path,
        &leading_branch,
        guard,
        timeout,
        crate::git::StartedBy::User,
    )?;
    let current_branch = crate::git::current_branch(repo_path).ok();
    Ok(PullOutcome::Pulled {
        default_warning: default_warning_for(repo_path, current_branch.as_deref()),
        current_branch,
    })
}

/// How `branch` compares with the repository's default, for a refresh
/// worker to carry to its completion.
fn default_warning_for(
    repo_path: &std::path::Path,
    branch: Option<&str>,
) -> Option<crate::worker::BranchWarningKind> {
    branch.and_then(|branch| crate::git::branch_warning_kind(repo_path, branch))
}

/// A terminating PTY a launch has to outlive: the gone signal and the moment
/// the reaper force-kills it.
pub(crate) struct LaunchPredecessor {
    gone: super::PtyGone,
    deadline: std::time::Instant,
}

impl Engine {
    /// The terminating PTYs of `session_id` that run `provider`, which a new
    /// launch of that provider must wait for.
    pub(crate) fn terminating_predecessors(
        &self,
        session_id: &str,
        provider: &crate::model::ProviderKind,
    ) -> Vec<LaunchPredecessor> {
        self.terminating_ptys
            .iter()
            .filter(|entry| entry.kind == super::PrunedPtyKind::Agent)
            .filter(|entry| {
                entry.owner.as_ref().is_some_and(|owner| {
                    owner.session_id == session_id && owner.provider.as_ref() == Some(provider)
                })
            })
            .map(|entry| LaunchPredecessor {
                gone: entry.gone.signal(),
                deadline: entry.deadline,
            })
            .collect()
    }
}

/// Hold a launch until every previous run of its provider in the same agent
/// has gone. Each predecessor is force-killed at its own deadline plus
/// [`crate::process_sessions::KILL_SETTLE`]; one still there refuses this launch.
fn wait_for_predecessors(
    predecessors: &[LaunchPredecessor],
    request: &crate::worker::AgentLaunchRequest,
    tx: &std::sync::mpsc::Sender<WorkerEvent>,
) -> Result<(), crate::status_text::StatusText> {
    if predecessors.is_empty() {
        return Ok(());
    }
    let provider = request.provider.as_str();
    let label = request.session.display_label();
    let _ = tx.send(WorkerEvent::PollerStatus(StatusUpdate::info(
        crate::status_text![
            "Waiting for the previous ",
            q(provider),
            " of agent ",
            q(label.clone()),
            " to finish before starting it again\u{2026}"
        ],
    )));
    for predecessor in predecessors {
        let bound = predecessor
            .deadline
            .saturating_duration_since(std::time::Instant::now())
            + crate::process_sessions::KILL_SETTLE;
        if !predecessor.gone.wait(bound) {
            return Err(crate::status_text![
                format!("the previous {provider} of agent "),
                q(label),
                " was still shutting down after dux force-closed it, so this one was not \
                 started rather than run two of them in one worktree. Try again in a moment."
            ]);
        }
    }
    Ok(())
}

/// The final a create-agent op ends on, worded once for both surfaces.
/// `cloned` is set for a clone's first agent, so a failure also says what the
/// clone already did.
pub(super) fn create_launch_final(
    outcome: &crate::engine::CreateLaunchOutcome,
    cloned: Option<&crate::clone_project::ClonedFor>,
) -> crate::engine::Final {
    use crate::engine::{CreateLaunchOutcome, Final};
    // `attempted` is the name the create had settled on when it failed, which
    // a review copy of a pull request makes different from the name asked for.
    let after_clone =
        |message: crate::status_text::StatusText, attempted: Option<&str>| match cloned {
            Some(cloned) => cloned.agent_missing_named(attempted, message),
            None => message,
        };
    match outcome {
        CreateLaunchOutcome::Committed {
            status_message,
            quiet_on,
            warns,
        } => if *warns {
            Final::warning(status_message.clone())
        } else {
            Final::info(status_message.clone())
        }
        .quiet_on(*quiet_on),
        CreateLaunchOutcome::StartupFailed {
            branch_name,
            error,
            log_kept,
            notes,
        } => {
            // Sticky: provisioning stopped part-way, so the message sends the
            // user to the startup command logs, an action outside the toast, or
            // says why there is none; the create's notes follow the failure.
            let failure = match (cloned, *log_kept) {
                (Some(cloned), true) => cloned.startup_failed(branch_name, error),
                (Some(cloned), false) => cloned.startup_failed_unlogged(error),
                (None, true) => crate::status_text![
                    "Startup command failed for agent ",
                    q(branch_name),
                    ": ",
                    error.clone(),
                    ". Open the startup command logs for details."
                ],
                (None, false) => error.clone(),
            };
            Final::error(match notes {
                Some(notes) => {
                    crate::status_text![failure, " ", notes.clone()]
                }
                None => failure,
            })
            .sticky()
        }
        CreateLaunchOutcome::PersistFailed {
            error,
            attempted_name,
            left_folder,
            left_branch,
            persons_worktree,
        } => {
            // Sticky: the worktree exists but its session row does not, so dux
            // forgets it on restart and leaves the directory for the user.
            let failed = format!("Could not save the new agent: {error}.");
            let message = match (left_folder, left_branch) {
                (Some(folder), Some(branch)) => crate::status_text![
                    format!("{failed} Its working copy "),
                    n(folder),
                    " and branch ",
                    q(branch),
                    " are left on disk."
                ],
                (Some(folder), None) => crate::status_text![
                    format!("{failed} Its working copy "),
                    n(folder),
                    " is left on disk."
                ],
                (None, Some(branch)) => crate::status_text![
                    format!("{failed} Its branch "),
                    q(branch),
                    " is left behind."
                ],
                (None, None) => failed.into(),
            };
            let message = match persons_worktree {
                Some(worktree) => crate::agent_job::persons_worktree_left_told(message, worktree),
                None => message,
            };
            Final::error(after_clone(message, attempted_name.as_deref())).sticky()
        }
        CreateLaunchOutcome::Failed {
            message,
            attempted_name,
        } => Final::error(after_clone(message.clone(), attempted_name.as_deref())),
    }
}

/// The failure a create worker of `request` posts under `op_id` when it
/// panics: an agent to work in the person's own worktree says it was left as
/// it was.
fn create_worker_panic_event(
    request: &CreateAgentRequest,
    op_id: String,
) -> Box<dyn FnOnce(String) -> WorkerEvent + Send> {
    let persons_worktree = request.persons_worktree().map(std::path::Path::to_path_buf);
    Box::new(move |reason| {
        let message: crate::status_text::StatusText =
            format!("Agent-creation worker panicked: {reason}").into();
        WorkerEvent::CreateAgentFailed {
            status_op_id: op_id,
            attempted_name: None,
            message: match persons_worktree {
                Some(worktree) => crate::agent_job::persons_worktree_left_told(message, &worktree),
                None => message,
            },
        }
    })
}

/// What Recover config adds when the file's `[server.auth]` had no password
/// but the running dux has one: the running password stayed.
fn recover_kept_password_note() -> crate::status_text::StatusText {
    crate::status_text![
        "The file's [server.auth] had no password but the running dux has one, so the running \
         password was kept. To remove it, run ",
        q("dux config set server.auth.password_hash \"\""),
        "."
    ]
}

/// What Recover config adds when the file's `[server.auth]` could not be read,
/// so the running settings were written back.
fn recover_unreadable_auth_note(
    running: &crate::config_auth::ServerAuthConfig,
    reason: &str,
) -> crate::status_text::StatusText {
    let password = if running.has_password() {
        "a password is set"
    } else {
        "no password is set"
    };
    crate::status_text![
        format!(
            "The file's [server.auth] could not be read, so the running dux's web password \
             settings were written back ({password}); check them with "
        ),
        q("dux config get server.auth"),
        format!(". What could not be read: {reason}")
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The commands a Recover config note names reach the web as chips and the
    /// status line in quotes, never between backticks.
    #[test]
    fn the_recover_notes_name_their_commands_as_chips() {
        for (note, command) in [
            (
                recover_kept_password_note(),
                "dux config set server.auth.password_hash \"\"",
            ),
            (
                recover_unreadable_auth_note(
                    &crate::config_auth::ServerAuthConfig {
                        password_hash: "set".to_string(),
                        ..crate::config_auth::ServerAuthConfig::default()
                    },
                    "not TOML",
                ),
                "dux config get server.auth",
            ),
        ] {
            assert!(!note.contains('`'), "{note}");
            assert!(note.contains(&format!("\"{command}\"")), "{note}");
            assert!(
                note.segments().expect("built from parts").contains(
                    &crate::prose::ProseSegment::Name {
                        name: command.to_string(),
                        quoted: true,
                    }
                ),
                "{note:?}"
            );
        }
    }
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::ids::TabId;
    use crate::statusline::StatusTone;

    /// Feed a status update into a controller the way a surface's reaction
    /// handler does.
    fn show(status: &mut crate::statusline::KeyedStatusController, update: &StatusUpdate) {
        status.set(
            std::time::Instant::now(),
            update.key.clone(),
            update.tone,
            update.message.clone(),
        );
    }

    #[test]
    fn push_and_pull_keep_their_spinners_while_their_workers_run() {
        // Neither of these operations has an op registry of its own, so liveness
        // must not be derived by enumerating registries: both would be called
        // timed out twenty seconds in, whatever the network was doing.
        // Registration happens in the two spawn primitives instead, so both are
        // covered without either dispatch site knowing about it.
        let (mut engine, tmp) = test_engine();
        let mut status = crate::statusline::KeyedStatusController::emitting_finals()
            .with_live_keys(engine.live_status_keys.clone());
        let t0 = std::time::Instant::now();

        // Pull goes through `spawn_command_worker`; its busy rides the worker
        // channel, posted ahead of anything that worker can send. It is
        // dispatched first, while the channel is still empty: the push worker
        // fails within milliseconds on this non-repository directory and posts
        // its completion onto the same channel, so with push first that
        // completion can land ahead of the pull's busy.
        engine
            .apply(Command::Pull {
                repo_path: tmp.path().to_path_buf(),
                target: PullTarget::Session,
                busy_message: "Pulling latest changes\u{2026}".to_string().into(),
                already_running_message: "A pull is already running.".to_string().into(),
            })
            .expect("apply succeeds");
        let Ok(WorkerEvent::CommandWorkerStarted(pull_busy)) = engine.worker_rx.try_recv() else {
            panic!("expected the pull busy ahead of anything the worker sends")
        };
        let pull_key = pull_busy.key.clone().expect("the pull busy is keyed");
        show(&mut status, &pull_busy);

        // Push goes through `spawn_status_op`; its busy rides the reaction.
        let reaction = engine
            .apply(Command::Push {
                worktree_path: tmp.path().to_path_buf(),
            })
            .expect("apply succeeds");
        let EventReaction::Status(push_busy) = reaction else {
            panic!("expected a pending busy from the push dispatch")
        };
        let push_key = push_busy.key.clone().expect("the push busy is keyed");
        assert_eq!(push_busy.tone, StatusTone::Busy);
        show(&mut status, &push_busy);

        assert!(engine.status_op_is_live(&push_key));
        assert!(engine.status_op_is_live(&pull_key));

        let changes = c_tick(&mut status, t0);
        assert!(
            changes.upgraded.is_empty(),
            "neither may be called timed out while its worker runs, got {:?}",
            changes.upgraded
        );
        assert_eq!(
            changes.refreshed.len(),
            2,
            "both spinners are re-sent instead, got {:?}",
            changes.refreshed
        );

        // Each is retired by its own final, and only its own.
        show(
            &mut status,
            &StatusUpdate::info("Pushed.").with_key(push_key.clone()),
        );
        assert!(!engine.status_op_is_live(&push_key));
        assert!(
            engine.status_op_is_live(&pull_key),
            "one final must not retire the other operation"
        );
        show(
            &mut status,
            &StatusUpdate::error("Pull failed.").with_key(pull_key.clone()),
        );
        assert!(!engine.status_op_is_live(&pull_key));
        assert!(
            engine.live_status_keys.is_empty(),
            "and nothing is left registered: {:?}",
            engine.live_status_keys
        );
    }

    fn c_tick(
        status: &mut crate::statusline::KeyedStatusController,
        t0: std::time::Instant,
    ) -> crate::statusline::StatusTickChanges {
        status.tick(
            t0 + crate::statusline::BUSY_TIMEOUT + std::time::Duration::from_secs(1),
            crate::statusline::BUSY_TIMEOUT,
        )
    }

    #[test]
    fn a_worker_that_cannot_be_spawned_takes_its_spinner_and_its_op_with_it() {
        // The one path that emits a busy and can then never produce a final.
        // Abandoning the operation is what stops the spinner outliving the
        // process: the keyed error replaces it on screen, and dropping the
        // registration stops liveness heartbeating it in the meantime.
        let (mut engine, _tmp) = test_engine();
        let op = crate::engine::status_op("Creating a new agent\u{2026}").resolve_in_handler(
            |_: &crate::engine::CreateLaunchOutcome| crate::engine::Final::clear(),
        );
        let op_id = op.id().to_string();
        let _ = engine.begin_status_op(&op);
        engine.pending_create_ops.insert(op_id.clone(), op);
        assert!(engine.status_op_is_live(&op_id));

        engine.abandon_status_op(&op_id);

        assert!(
            !engine.status_op_is_live(&op_id),
            "a spinner nothing will ever answer must not be heartbeated"
        );
        assert!(
            engine.pending_create_ops.is_empty(),
            "and the op it would have resolved is dropped with it"
        );
    }

    /// The counter behind "did this surface change anything on this iteration?".
    /// It has to move for EVERY apply, including one the reload barrier defers,
    /// because the caller is asking about activity, not about success.
    #[test]
    fn every_applied_command_moves_the_apply_counter() {
        let (mut engine, _tmp) = test_engine();
        let before = engine.command_applies;
        let _ = engine.apply(Command::RecoverConfig);
        assert_eq!(
            engine.command_applies,
            before.wrapping_add(1),
            "an ordinary apply must be counted"
        );

        engine.reloading = true;
        let deferred_before = engine.command_applies;
        let _ = engine.apply(Command::ReloadConfig);
        assert_eq!(
            engine.command_applies,
            deferred_before.wrapping_add(1),
            "a deferred apply is still a caller asking for something"
        );
    }

    #[test]
    fn config_mutation_is_deferred_unchanged_while_reload_barrier_is_open() {
        let (mut engine, _tmp) = test_engine();
        engine.reloading = true;
        let original_macros = engine.config.macros.clone();
        let mut deferred_macros = original_macros.clone();
        deferred_macros.entries.insert(
            "deferred".to_string(),
            crate::config::MacroEntry {
                text: "echo deferred".to_string(),
                surface: crate::config::MacroSurface::Both,
            },
        );

        let reaction = engine
            .apply(Command::UpdateMacros {
                macros: deferred_macros,
            })
            .expect("defer config mutation");

        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.config.macros, original_macros);
        assert_eq!(engine.deferred_commands.len(), 1);
        assert!(matches!(
            engine.deferred_commands.first(),
            Some(Command::UpdateMacros { .. })
        ));
    }

    #[test]
    fn duplicate_project_add_reports_the_registered_project_without_adding_a_second_row() {
        let (mut engine, tmp) = test_engine();
        let path = tmp.path().join("shared-project");
        let registered = sample_project("registered", path.to_string_lossy().as_ref());
        engine.projects.push(registered.clone());

        let mut duplicate = sample_project("duplicate", path.to_string_lossy().as_ref());
        duplicate.name = "Losing request".to_string();
        let reaction = engine
            .apply(Command::PersistProject {
                action: Box::new(ProjectPersistenceAction::Add {
                    project: Box::new(duplicate),
                    status_message: "Added losing request".to_string().into(),
                }),
                status_op_id: Some("ignored-for-inline-add".to_string()),
            })
            .expect("deduplicate project add");

        let EventReaction::ProjectPersistenceOutcome(outcome) = reaction else {
            panic!("expected an inline project persistence outcome");
        };
        assert!(matches!(
            outcome.view,
            ProjectPersistenceView::Added {
                ref project_id,
                ref status_message,
            } if project_id == "registered"
                && status_message.contains(&registered.name)
        ));
        assert_eq!(outcome.status_op_id, None);
        assert_eq!(engine.projects.len(), 1);
        assert_eq!(engine.projects[0].id, "registered");
    }

    #[test]
    fn remove_project_closes_project_terminals_but_not_other_projects() {
        let (mut engine, _tmp) = test_engine();
        let repo1 = tempfile::tempdir().expect("p1 dir");
        let repo2 = tempfile::tempdir().expect("p2 dir");
        engine.projects.push(sample_project(
            "p1",
            repo1.path().to_string_lossy().as_ref(),
        ));
        engine.projects.push(sample_project(
            "p2",
            repo2.path().to_string_lossy().as_ref(),
        ));
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (t1, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("terminal on p1");
        let (t2, _) = engine
            .create_project_terminal("p2", 24, 80)
            .expect("terminal on p2");

        engine
            .apply(Command::RemoveProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("remove project");

        assert!(
            !engine.companion_terminals.contains_key(&t1),
            "removing a project must close its project terminals"
        );
        assert!(
            engine.terminating_ptys.iter().any(|t| t.id == t1),
            "the closed terminal is reaped gracefully via the terminating set"
        );
        assert!(
            engine.companion_terminals.contains_key(&t2),
            "another project's terminal must be untouched"
        );
        // Pin the surviving project by name: "p1 is absent" alone is also true
        // of a remove that wiped every project.
        assert_eq!(
            engine
                .projects
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["p2"],
            "only the removed project is gone",
        );
    }

    #[test]
    fn removing_a_project_is_refused_while_one_of_its_agents_launches_or_is_being_created() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let try_remove = |engine: &mut Engine| {
            engine.apply(Command::RemoveProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
        };
        let remove = |engine: &mut Engine| try_remove(engine).expect("the command answers");
        let still_there = |engine: &Engine| {
            engine.projects.iter().any(|p| p.id == "p1")
                && engine.sessions.iter().any(|s| s.id == "s1")
        };

        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));
        let reaction = remove(&mut engine);
        let EventReaction::Status(status) = reaction else {
            panic!("a refusal status")
        };
        assert_eq!(status.tone, StatusTone::Error);
        assert!(status.message.contains("launching"), "{}", status.message);
        assert!(still_there(&engine));
        engine.clear_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1-slot")));

        engine.note_create_started("op-c", Some("p1"), None);
        let reaction = remove(&mut engine);
        let EventReaction::Status(status) = reaction else {
            panic!("a refusal status")
        };
        assert_eq!(status.tone, StatusTone::Error);
        assert!(
            status.message.contains("being created"),
            "{}",
            status.message
        );
        assert!(still_there(&engine));

        // With a followed create behind it, the refusal names that operation.
        let policy = crate::operations::OperationPolicy {
            unknown_after: std::time::Duration::from_secs(60),
            retention: std::time::Duration::from_secs(60),
        };
        engine.operations.open(
            "op-c",
            crate::operations::OperationKind::AgentCreate,
            policy,
            std::time::Instant::now(),
        );
        engine
            .operations
            .admit(
                Some("op-c"),
                &[],
                &[crate::operations::Hold::shared(InFlightKey::Project(
                    "p1".to_string(),
                ))],
            )
            .unwrap();
        let Err(refused) = try_remove(&mut engine) else {
            panic!("refused")
        };
        assert!(refused.to_string().contains("op-c"), "{refused}");
        engine.note_create_finished("op-c");
        engine.operations.finish(
            "op-c",
            StatusTone::Info,
            "",
            None,
            std::time::Instant::now(),
        );

        // And a followed start of the launching tab.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));
        engine.operations.open(
            "op-start",
            crate::operations::OperationKind::AgentStart,
            policy,
            std::time::Instant::now(),
        );
        engine
            .operations
            .admit(
                Some("op-start"),
                &[],
                &[crate::operations::Hold::exclusive(InFlightKey::Agent(
                    "s1".to_string(),
                ))],
            )
            .unwrap();
        let Err(refused) = try_remove(&mut engine) else {
            panic!("refused")
        };
        assert!(refused.to_string().contains("op-start"), "{refused}");
        assert!(still_there(&engine));
    }

    #[test]
    fn delete_project_removes_its_sessions_worktrees_and_project() {
        // The worktree-deleting project delete (distinct from RemoveProject, which
        // keeps worktrees) drops the project row and memory at once and sends each
        // session through the deferred, worker-run removal a single delete takes.
        // A worktree path git never had makes the removal say the worktree was already
        // gone without a real checkout (the removal itself is covered in `engine::removal`).
        let (mut engine, tmp) = test_engine();
        let proj = crate::engine::test_support::repo(tmp.path());
        engine
            .projects
            .push(sample_project("p1", proj.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().join("wt-gone").to_str().unwrap().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        crate::engine::test_support::record_agents_worktrees(&engine);
        let reaction = engine
            .apply(Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("delete project");
        let EventReaction::Multi(started) = reaction else {
            panic!("expected the cascade's busy");
        };
        let Some(EventReaction::Status(busy)) = started.first() else {
            panic!("the busy leads");
        };
        assert_eq!(busy.tone, StatusTone::Busy);
        crate::engine::test_support::finish_mount_check(&mut engine);
        assert!(
            engine.projects.iter().all(|p| p.id != "p1"),
            "project must be gone from memory"
        );
        assert!(
            engine.sessions.iter().all(|s| s.id != "s1"),
            "session must be gone from memory"
        );

        let event = crate::engine::test_support::next_worker_event(
            &engine,
            std::time::Duration::from_secs(20),
        )
        .expect("the removal reports");
        let EventReaction::Status(status) = engine.process_worker_event(event) else {
            panic!("expected the cascade's final");
        };
        assert_eq!(status.key, busy.key, "the final replaces the busy");
        assert_eq!(status.tone, StatusTone::Info, "expected a success status");
        assert!(
            status.message.contains("its agent") && status.message.contains("was already gone"),
            "message should mention the removed agent and the worktree that was gone: {}",
            status.message
        );
    }

    #[test]
    fn delete_project_goes_ahead_past_an_agent_delete_already_in_progress() {
        // That agent's own removal is already running and reports on its own;
        // the project delete neither refuses nor runs it a second time.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session);
        engine.pending_deletions.insert("s1".to_string());

        let reaction = engine
            .apply(Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("apply returns Ok");
        let settled = crate::engine::test_support::finish_mount_check(&mut engine);
        let tones: Vec<StatusTone> = [reaction, settled]
            .iter()
            .flat_map(|reaction| match reaction {
                EventReaction::Multi(all) => all.iter().collect(),
                other => vec![other],
            })
            .filter_map(|r| match r {
                EventReaction::Status(status) => Some(status.tone),
                _ => None,
            })
            .collect();
        assert_eq!(tones, vec![StatusTone::Busy, StatusTone::Info]);
        assert!(engine.projects.iter().all(|p| p.id != "p1"));
        assert!(engine.sessions.iter().all(|s| s.id != "s1"));
        assert!(
            engine.pending_deletions.contains("s1"),
            "the running removal is left to finish"
        );
    }

    #[test]
    fn delete_project_refuses_while_a_tab_is_launching() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session);
        // Mark the session-slot tab's launch in flight, under the id
        // `AgentSession::slot_tab_id` resolves to for this fixture.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));

        let reaction = engine
            .apply(Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("apply returns Ok");

        match reaction {
            EventReaction::Status(status) => {
                assert_eq!(status.tone, StatusTone::Error);
            }
            _ => panic!("expected an error Status"),
        }
        assert!(
            engine.projects.iter().any(|p| p.id == "p1"),
            "the project must be untouched when the launch guard fires"
        );
    }

    /// The engine decided which CLI a launch runs before it dispatched it, so
    /// the launch starts at once and asks the CLI nothing.
    #[test]
    fn a_dispatched_launch_starts_without_asking_the_cli_its_version() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let folder = tmp.path().join("agent-folder");
        std::fs::create_dir_all(&folder).expect("agent folder");
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = folder.to_string_lossy().to_string();
        engine.sessions.push(session.clone());

        // A stand-in named like a program tests may run, so the spawn guard lets
        // it start; its `cli` setting makes dux ask it for its version.
        let bin = tempfile::tempdir().expect("bin folder");
        let log = bin.path().join("log");
        let program = bin.path().join("sh");
        crate::conversation::test_scripts::write(
            &program,
            &format!(
                "if [ \"$1\" = --version ]; then\n  echo asked >> '{log}'\n  sleep 1\n  \
                 echo answered >> '{log}'\n  echo '2.1.348 (Claude Code)'\n  exit 0\nfi\n\
                 echo launched >> '{log}'\nexec cat\n",
                log = log.display()
            ),
        );

        let mut request = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        request.provider_config.command = program.to_string_lossy().into_owned();
        request.provider_config.args = Vec::new();
        request.provider_config.cli = Some("claude".to_string());
        let reaction = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert!(
            matches!(&reaction, EventReaction::DispatchAgentLaunchView(view) if view.launched),
            "the launch must be dispatched for this test to say anything"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let ready = loop {
            let event = engine
                .worker_rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("the launch reports");
            let outcome = match &event {
                WorkerEvent::AgentLaunchReady(_) => Some(true),
                WorkerEvent::AgentLaunchFailed(_) => Some(false),
                _ => None,
            };
            engine.process_worker_event(event);
            if let Some(ready) = outcome {
                break ready;
            }
        };
        assert!(ready, "the stand-in starts");
        // The program writes its line as it starts; give it the moment it takes.
        let lines = || std::fs::read_to_string(&log).unwrap_or_default();
        let settle = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !lines().contains("launched") && std::time::Instant::now() < settle {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(lines(), "launched\n");
    }

    #[test]
    fn dispatch_agent_launch_refuses_a_closing_session() {
        // The shared launch chokepoint must refuse a launch into
        // a session that is mid-deletion (`closing_sessions`), covering every
        // launch path (reconnect, resume-fallback, web-dormant-relaunch,
        // session-slot reconnect) that funnels through DispatchAgentLaunch.
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session.clone());
        engine.closing_sessions.insert("s1".to_string());

        let request = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        let reaction = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");

        match reaction {
            EventReaction::DispatchAgentLaunchView(view) => {
                assert!(!view.launched, "a closing session must not launch");
                let status = view.status.expect("a refusal status");
                assert!(
                    status.message.contains("being deleted"),
                    "msg: {}",
                    status.message
                );
            }
            _ => panic!("expected DispatchAgentLaunchView"),
        }
        // No in-flight launch key was set (the guard returned before dispatch).
        assert!(!engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1"))));
    }

    /// A launch refused before anything started holds no reservation: the other
    /// agents in the same folder, which the launch would have stopped, keep
    /// taking new attaches instead of every other device being turned away
    /// for the spinner's half hour.
    #[test]
    fn a_refused_launch_leaves_the_agents_in_its_folder_open_to_attach() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let shared = tmp.path().join("shared-folder");
        std::fs::create_dir_all(&shared).expect("shared folder");
        for id in ["s1", "s2"] {
            let mut session = sample_session(id, "p1", id);
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = shared.to_string_lossy().to_string();
            engine
                .session_store
                .upsert_session(&session)
                .expect("store");
            engine.sessions.push(session);
        }
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let running = crate::pty::PtyClient::spawn("/bin/sh", &args, &shared, 24, 80, 100)
            .expect("spawn the running agent");
        engine.providers.insert(TabId::new("s2-slot"), running);
        // s1 is being deleted, so its launch is refused before it starts.
        engine.closing_sessions.insert("s1".to_string());

        let session = engine
            .sessions
            .iter()
            .find(|session| session.id == "s1")
            .cloned()
            .expect("s1");
        let request = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        let reaction = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert!(
            matches!(&reaction, EventReaction::DispatchAgentLaunchView(view) if !view.launched),
            "the launch must be refused for this test to say anything"
        );
        let other = crate::attachments::Target {
            kind: crate::attachments::TargetKind::Tab,
            id: "s2-slot".to_string(),
            agent: Some("s2".to_string()),
        };
        assert!(
            engine
                .attachments
                .attach("another-device", other, None, None)
                .is_ok(),
            "a refused launch must not keep the other agents in its folder reserved"
        );
    }

    /// A project change the engine refused, or put off behind a reload, ends
    /// no keyed record, so it holds no reservation: the project's agents keep
    /// taking new attaches instead of being marked as being changed for half
    /// an hour.
    #[test]
    fn a_refused_or_deferred_project_change_leaves_the_projects_agents_open_to_attach() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "s1");
        engine
            .session_store
            .upsert_session(&session)
            .expect("store");
        engine.sessions.push(session);
        let target = || crate::attachments::Target {
            kind: crate::attachments::TargetKind::Tab,
            id: "s1-slot".to_string(),
            agent: Some("s1".to_string()),
        };
        let change = |key: &str| Command::PersistProject {
            action: Box::new(crate::worker::ProjectPersistenceAction::Remove {
                project_id: "p1".to_string(),
                project_name: "repo".to_string(),
            }),
            status_op_id: Some(key.to_string()),
        };

        // A reload puts the change off: nothing will answer under its key.
        engine.reloading = true;
        let deferred = engine.apply(change("op-deferred"));
        assert!(
            matches!(deferred, Ok(EventReaction::Nothing)),
            "the reload must put the change off for this test to say anything"
        );
        assert!(
            engine
                .attachments
                .attach("device-a", target(), None, None)
                .is_ok(),
            "a deferred change must not keep the project's agents reserved"
        );

        // The project's earlier save is still running, so the change is refused.
        engine.reloading = false;
        engine.late_config_saves.project_save_started("p1");
        let refused = engine.apply(change("op-refused"));
        assert!(
            refused.is_err(),
            "the earlier save must refuse the change for this test to say anything"
        );
        assert!(
            engine
                .attachments
                .attach("device-b", target(), None, None)
                .is_ok(),
            "a refused change must not keep the project's agents reserved"
        );
    }

    /// An accepted launch keeps the other agents in its folder reserved until
    /// it reports: nothing else attaches there while it starts, and the
    /// reservation ends with the launch's own report.
    #[test]
    fn an_accepted_launch_keeps_the_agents_in_its_folder_reserved_until_it_reports() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let shared = tmp.path().join("shared-folder");
        std::fs::create_dir_all(&shared).expect("shared folder");
        for id in ["s1", "s2"] {
            let mut session = sample_session(id, "p1", id);
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = shared.to_string_lossy().to_string();
            engine
                .session_store
                .upsert_session(&session)
                .expect("store");
            engine.sessions.push(session);
        }
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let running = crate::pty::PtyClient::spawn("/bin/sh", &args, &shared, 24, 80, 100)
            .expect("spawn the other running agent");
        engine.providers.insert(TabId::new("s2-slot"), running);

        let session = engine
            .sessions
            .iter()
            .find(|session| session.id == "s1")
            .cloned()
            .expect("s1");
        let request = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        let reaction = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert!(
            matches!(&reaction, EventReaction::DispatchAgentLaunchView(view) if view.launched),
            "the launch must be accepted for this test to say anything"
        );
        let target = || crate::attachments::Target {
            kind: crate::attachments::TargetKind::Tab,
            id: "s2-slot".to_string(),
            agent: Some("s2".to_string()),
        };
        assert!(
            engine
                .attachments
                .attach("device-a", target(), None, None)
                .is_err(),
            "an accepted launch must keep the other agents in its folder reserved"
        );

        // The launch reports, ready or failed: either one is its report.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("the launch reports");
            let reported = matches!(
                event,
                WorkerEvent::AgentLaunchReady(_) | WorkerEvent::AgentLaunchFailed(_)
            );
            engine.process_worker_event(event);
            if reported {
                break;
            }
        }
        assert!(
            engine
                .attachments
                .attach("device-b", target(), None, None)
                .is_ok(),
            "the launch's report must end the reservation"
        );
    }

    /// A launch whose environment cannot be resolved fails the way a launch
    /// that cannot spawn does: nothing runs, and the tab keeps a recorded
    /// failure with the refusal as its reason.
    #[test]
    fn dispatch_agent_launch_fails_on_an_environment_it_cannot_resolve() {
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/tmp/p1");
        project.env.insert("BROKEN".to_string(), "x$".to_string());
        engine.projects.push(project);
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session.clone());

        let request = engine.build_agent_launch_request(
            session.clone(),
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the launch answers");
        let reaction = engine.process_worker_event(event);

        let message = match reaction {
            EventReaction::AgentLaunchFailedView(outcome) => match *outcome {
                crate::engine::AgentLaunchFailedOutcome::Reconnect { message, .. } => message,
                other => panic!("expected a reconnect failure, got {other:?}"),
            },
            other => panic!("expected a failed launch, got {other:?}"),
        };
        assert!(
            message.starts_with(
                "dux did not start agent \"s1-title\": environment variable BROKEN could not be \
                 resolved, because its value has invalid expansion syntax. Fix or remove it in \
                 the environment variables of project \"p1-name\", then try again."
            ),
            "{message}"
        );
        assert_eq!(
            message.chip_names(),
            ["s1-title", "p1-name"],
            "the agent and the project are chips: {message:?}"
        );
        assert!(engine.tab_last_run_failed(session.slot_tab_id().as_str()));
        assert!(engine.providers.is_empty(), "nothing was started");
    }

    /// A launch over a tab that already has a LIVE process is refused before
    /// anything is spawned. Letting it through would replace the entry in
    /// `providers`, and the displaced client's drop SIGKILLs the child it names,
    /// so a working agent would be killed by a redundant launch with nothing
    /// said anywhere.
    #[test]
    fn dispatch_agent_launch_refuses_a_tab_that_is_already_running() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session.clone());
        // `cat` sits waiting on its input, so this provider is genuinely live.
        let live =
            crate::pty::PtyClient::spawn_with_env("cat", &[], worktree.path(), 24, 80, 100, &[])
                .expect("spawn cat");
        let live_pid = live.child_process_id();
        engine
            .providers
            .insert(session.slot_tab_id().to_owned(), live);

        let request = engine.build_agent_launch_request(
            session.clone(),
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        let reaction = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");

        match reaction {
            EventReaction::DispatchAgentLaunchView(view) => {
                assert!(!view.launched, "a tab with a live process must not launch");
                let status = view.status.expect("a refusal status");
                assert!(
                    status.message.contains("already running"),
                    "msg: {}",
                    status.message
                );
            }
            _ => panic!("expected DispatchAgentLaunchView"),
        }
        assert_eq!(
            engine
                .providers
                .get(session.slot_tab_id())
                .and_then(crate::pty::PtyClient::child_process_id),
            live_pid,
            "the running child must still be the one in the tab"
        );
    }

    /// A dispatched launch clears the tab's recorded failure, and a REFUSED one
    /// leaves it standing. This one chokepoint is why an explicit start, a
    /// reconnect and a create all get past the diagnosis card without any of
    /// them asking for it, and why a refusal (which ran nothing) does not.
    #[test]
    fn dispatch_agent_launch_clears_a_recorded_failure_only_when_it_launches() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session.clone());
        engine.mark_tab_run_failed(
            session.slot_tab_id(),
            crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );

        let request = engine.build_agent_launch_request(
            session.clone(),
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        let reaction = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert!(
            matches!(reaction, EventReaction::DispatchAgentLaunchView(ref v) if v.launched),
            "the launch must actually dispatch for this test to say anything"
        );
        assert!(!engine.tab_last_run_failed(session.slot_tab_id().as_str()));

        // Now the refusal side: a closing session runs nothing, so the verdict
        // it would have replaced must survive.
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s2", "p1", "feat/y");
        engine.sessions.push(session.clone());
        engine.closing_sessions.insert("s2".to_string());
        engine.mark_tab_run_failed(
            session.slot_tab_id(),
            crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );
        let request = engine.build_agent_launch_request(
            session.clone(),
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
        );
        let _ = engine
            .apply(Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert!(
            engine.tab_last_run_failed(session.slot_tab_id().as_str()),
            "a refused dispatch launched nothing, so it clears nothing"
        );
    }

    #[test]
    fn reorder_agents_moves_across_projects_globally_and_persists() {
        let (mut engine, _tmp) = test_engine();
        // Two projects interleaved: p1-a, p1-b, p2-x, p2-y (Vec order).
        for (id, proj) in [("a", "p1"), ("b", "p1"), ("x", "p2"), ("y", "p2")] {
            let session = sample_session(id, proj, id);
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }

        // Global reorder: interleave across project boundaries, with x (p2) between the
        // two p1 agents. Impossible under the old project-grouped model; the whole
        // point of the flat model.
        engine
            .apply(Command::ReorderAgents {
                session_ids: vec!["a".into(), "x".into(), "b".into(), "y".into()],
            })
            .expect("apply");

        let vec_order: Vec<String> = engine.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(vec_order, vec!["a", "x", "b", "y"]);

        // Persisted: reload reflects the same global order (load_sessions orders by
        // the now-global sort_order).
        let reloaded: Vec<String> = engine
            .session_store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(reloaded, vec!["a", "x", "b", "y"]);
    }

    #[test]
    fn reorder_agents_rejects_incomplete_set() {
        let (mut engine, _tmp) = test_engine();
        for (id, proj) in [("a", "p1"), ("b", "p2")] {
            let session = sample_session(id, proj, id);
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        // Only one of the two sessions, not the complete set.
        let err = engine
            .apply(Command::ReorderAgents {
                session_ids: vec!["a".into()],
            })
            .map(|_| ())
            .expect_err("incomplete set must error");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (
                crate::answer::Reason::Changed,
                Some(crate::answer::Subject::List)
            ),
            "{err}"
        );
        assert!(err.to_string().contains("agents changed"), "err: {err}");
    }

    #[test]
    fn reorder_agents_rejects_extra_id() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("a", "p1", "a"));
        let err = engine
            .apply(Command::ReorderAgents {
                session_ids: vec!["a".into(), "ghost".into()],
            })
            .map(|_| ())
            .expect_err("extra id must error");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (
                crate::answer::Reason::Changed,
                Some(crate::answer::Subject::List)
            ),
            "{err}"
        );
    }

    #[test]
    fn reorder_agents_rejects_duplicate_id() {
        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b"] {
            engine.sessions.push(sample_session(id, "p1", id));
        }
        let err = engine
            .apply(Command::ReorderAgents {
                session_ids: vec!["a".into(), "a".into()],
            })
            .map(|_| ())
            .expect_err("duplicate id must error");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (crate::answer::Reason::Invalid, None),
            "{err}"
        );
        assert!(err.to_string().contains("duplicate"), "err: {err}");
    }

    #[test]
    fn reorder_agents_rejects_no_ids_as_invalid() {
        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b"] {
            engine.sessions.push(sample_session(id, "p1", id));
        }
        let err = engine
            .apply(Command::ReorderAgents {
                session_ids: Vec::new(),
            })
            .map(|_| ())
            .expect_err("no ids must error");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (crate::answer::Reason::Invalid, None),
            "{err}"
        );
        assert!(err.to_string().contains("got 0"), "err: {err}");
    }

    #[test]
    fn a_sidebar_order_applies_every_list_and_the_sort_together() {
        use crate::model::{TerminalOwner, TerminalOwnerRef};
        use crate::wire::{SidebarOrder, SidebarPlacement};

        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b"] {
            let session = sample_session(id, "p1", id);
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        insert_terminal(&mut engine, "t1", 0);
        engine
            .companion_terminals
            .get_mut("t1")
            .expect("inserted")
            .owner = TerminalOwner::Project("p1".to_string());
        engine
            .terminal_rows
            .open(TerminalOwner::Project("p1".to_string()), "t1", 0, None);

        engine
            .apply_sidebar_order(SidebarOrder {
                expected_session_ids: vec!["a".into(), "b".into()],
                expected_terminal_ids: vec!["t1".into()],
                expected_sort: "active".into(),
                session_ids: vec!["b".into(), "a".into()],
                terminal_ids: vec!["t1".into()],
                placements: vec![SidebarPlacement {
                    terminal_id: "t1".into(),
                    after_agent: Some("b".into()),
                }],
                sort: "manual".into(),
            })
            .expect("apply the whole order");

        let order: Vec<String> = engine.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(order, vec!["b", "a"]);
        assert_eq!(engine.config.ui.agent_sort, "manual");
        assert_eq!(engine.terminal_list_after("t1"), Some("b"));
        assert_eq!(
            engine
                .companion_terminals
                .get("t1")
                .map(|terminal| terminal.owner.as_ref()),
            Some(TerminalOwnerRef::Project("p1"))
        );
    }

    #[test]
    fn a_stale_sidebar_order_changes_nothing() {
        use crate::wire::SidebarOrder;

        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b"] {
            engine.sessions.push(sample_session(id, "p1", id));
        }
        insert_terminal(&mut engine, "t1", 0);
        let before_sort = engine.config.ui.agent_sort.clone();

        let err = engine
            .apply_sidebar_order(SidebarOrder {
                expected_session_ids: vec!["b".into(), "a".into()],
                expected_terminal_ids: vec!["t1".into()],
                expected_sort: "active".into(),
                session_ids: vec!["b".into(), "a".into()],
                terminal_ids: vec!["t1".into()],
                placements: Vec::new(),
                sort: "manual".into(),
            })
            .expect_err("a stale order is refused");
        assert!(
            err.downcast_ref::<crate::wire::StaleOrder>().is_some(),
            "{err}"
        );

        let order: Vec<String> = engine.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(order, vec!["a", "b"]);
        assert_eq!(engine.config.ui.agent_sort, before_sort);
        assert_eq!(engine.companion_terminals["t1"].sort_order, 0);
    }

    #[test]
    fn a_sidebar_order_the_store_cannot_save_changes_nothing() {
        use crate::wire::SidebarOrder;

        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b"] {
            let session = sample_session(id, "p1", id);
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        insert_terminal(&mut engine, "t1", 0);
        insert_terminal(&mut engine, "t2", 1);
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .unwrap()
            .execute("DROP TABLE agent_sessions", [])
            .unwrap();
        let before_sort = engine.config.ui.agent_sort.clone();

        engine
            .apply_sidebar_order(SidebarOrder {
                expected_session_ids: vec!["a".into(), "b".into()],
                expected_terminal_ids: vec!["t1".into(), "t2".into()],
                expected_sort: "active".into(),
                session_ids: vec!["b".into(), "a".into()],
                terminal_ids: vec!["t2".into(), "t1".into()],
                placements: Vec::new(),
                sort: "manual".into(),
            })
            .expect_err("the store cannot save the agents' order");

        let order: Vec<String> = engine.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(order, vec!["a", "b"]);
        assert_eq!(engine.companion_terminals["t1"].sort_order, 0);
        assert_eq!(engine.companion_terminals["t2"].sort_order, 1);
        assert_eq!(engine.config.ui.agent_sort, before_sort);
    }

    #[test]
    fn a_stale_project_order_is_refused_as_stale() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo/one"));
        engine.projects.push(sample_project("p2", "/repo/two"));
        let before: Vec<String> = engine.projects.iter().map(|p| p.id.clone()).collect();

        let err = engine
            .reorder_projects_expecting(
                &["p2".to_string(), "p1".to_string()],
                &["p2".to_string(), "p1".to_string()],
            )
            .expect_err("the projects did not change");
        assert!(
            err.downcast_ref::<crate::wire::StaleOrder>().is_some(),
            "{err}"
        );
        let after: Vec<String> = engine.projects.iter().map(|p| p.id.clone()).collect();
        assert_eq!(after, before);
    }

    #[test]
    fn a_stale_tab_order_is_refused_as_stale() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.sessions.push(session);

        let err = engine
            .reorder_agent_tabs_expecting(
                "s1",
                &["a-tab-that-is-gone".to_string()],
                &["s1-slot".to_string()],
            )
            .expect_err("the strip did not change");
        assert!(
            err.downcast_ref::<crate::wire::StaleOrder>().is_some(),
            "{err}"
        );
        let tabs: Vec<String> = engine
            .ordered_tab_ids_for_session(SessionIdRef::new("s1"))
            .into_iter()
            .map(TabId::into_string)
            .collect();
        assert_eq!(tabs, vec!["s1-slot"]);
    }

    #[test]
    fn reorder_agent_tabs_tells_a_malformed_order_from_a_changed_list() {
        use crate::answer::{Reason, Subject};
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));

        for tab_ids in [vec!["s1-slot".into(), "s1-slot".into()], Vec::new()] {
            let err = engine
                .apply(Command::ReorderAgentTabs {
                    session_id: "s1".into(),
                    tab_ids,
                })
                .map(|_| ())
                .expect_err("a malformed order must error");
            let reasoned = crate::answer::reason_of(&err);
            assert_eq!(
                (reasoned.reason, reasoned.subject),
                (Reason::Invalid, None),
                "{err}"
            );
        }

        let err = engine
            .apply(Command::ReorderAgentTabs {
                session_id: "s1".into(),
                tab_ids: vec!["a-tab-that-is-gone".into()],
            })
            .map(|_| ())
            .expect_err("an order of another strip must error");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (Reason::Changed, Some(Subject::List)),
            "{err}"
        );
    }

    #[test]
    fn a_tab_order_save_failure_reads_its_kind_not_its_words() {
        let said = tab_order_save_failure(&anyhow::anyhow!(
            "tab t2 is not a tab of agent s1, so it cannot be placed"
        ))
        .to_string();
        assert!(said.ends_with("Try again."), "{said}");
        assert!(!said.contains("records disagree"), "{said}");

        let disagreed =
            tab_order_save_failure(&anyhow::Error::new(crate::storage::TabNotOfAgent {
                tab_id: "t2".into(),
                session_id: "s1".into(),
            }))
            .to_string();
        assert!(disagreed.contains("records disagree"), "{disagreed}");
        assert!(
            disagreed.contains("Restart dux so it reads the agent's tabs again."),
            "{disagreed}"
        );
        assert!(!disagreed.contains("Try again."), "{disagreed}");
    }

    /// A tab order sent with the strip it was read from, for an agent that is
    /// gone, is refused as an unknown agent rather than as a stale strip.
    #[test]
    fn a_tab_order_for_an_agent_that_is_gone_is_refused_as_unknown() {
        let (mut engine, _tmp) = test_engine();

        let err = engine
            .apply_wire(crate::wire::WireCommand::ReorderAgentTabs {
                session_id: "ghost".into(),
                tab_ids: vec!["t-gone".into()],
                expected_tab_ids: Some(vec!["t-gone".into()]),
            })
            .map(|_| ())
            .expect_err("the agent is gone");

        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (
                crate::answer::Reason::Unknown,
                Some(crate::answer::Subject::Session)
            ),
            "{err}"
        );
    }

    #[test]
    fn reorder_projects_happy_path_reorders_and_persists() {
        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b", "c"] {
            engine
                .projects
                .push(sample_project(id, &format!("/repo/{id}")));
            engine
                .session_store
                .upsert_project(&crate::config::ProjectConfig {
                    id: id.to_string(),
                    path: format!("/repo/{id}"),
                    name: Some(id.to_string()),
                    default_provider: None,
                    leading_branch: Some("main".to_string()),
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: std::collections::BTreeMap::default(),
                })
                .unwrap();
        }

        let reaction = engine
            .apply(Command::ReorderProjects {
                project_ids: vec!["c".into(), "a".into(), "b".into()],
            })
            .expect("apply");
        assert!(matches!(reaction, EventReaction::Nothing));

        let ids: Vec<String> = engine.projects.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids, vec!["c", "a", "b"]);
        let reloaded: Vec<String> = engine
            .session_store
            .load_projects()
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(reloaded, vec!["c", "a", "b"]);
    }

    #[test]
    fn reorder_projects_rejects_wrong_set() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("a", "/repo/a"));
        engine.projects.push(sample_project("b", "/repo/b"));

        // Missing one.
        let err = engine
            .apply(Command::ReorderProjects {
                project_ids: vec!["a".into()],
            })
            .map(|_| ())
            .expect_err("missing id must error");
        assert!(
            err.to_string().contains("exactly the current"),
            "err: {err}"
        );

        // Duplicate.
        let err = engine
            .apply(Command::ReorderProjects {
                project_ids: vec!["a".into(), "a".into()],
            })
            .map(|_| ())
            .expect_err("duplicate id must error");
        assert!(err.to_string().contains("duplicate"), "err: {err}");
    }

    /// Init a temp git repo with a committed `a.txt` so discard tests can both
    /// restore a tracked file and create an untracked one.
    fn discard_test_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let run = |args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("a.txt"), "original\n").expect("write file");
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "init"]);
        dir
    }

    #[test]
    fn discard_file_restores_tracked_file_from_head() {
        let repo = discard_test_repo();
        let file = repo.path().join("a.txt");
        std::fs::write(&file, "modified\n").expect("modify");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::DiscardFile {
                worktree_path: repo.path().to_path_buf(),
                path: "a.txt".to_string(),
                is_untracked: false,
                confirmed: crate::git::ConfirmedEntry::File,
            })
            .expect("apply");
        let reaction = finish_discard(&mut engine, reaction);

        match reaction {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, StatusTone::Info);
                assert!(
                    update
                        .message
                        .contains("Discarded unstaged changes to \"a.txt\"")
                );
                assert!(update.message.contains("Staged changes, if any, are kept"));
            }
            _ => panic!("expected Info status reaction"),
        }
        // The working copy is back to the committed content.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original\n");
    }

    /// A file row that a repository has since replaced is refused through
    /// the command and nothing is deleted: the confirmation named a file.
    #[test]
    fn discarding_a_repository_through_the_command_is_refused() {
        let repo = discard_test_repo();
        let nested = repo.path().join("clone");
        std::fs::create_dir_all(&nested).expect("folder");
        let status = crate::test_git::fixture_git()
            .args(["init", "-q", "-b", "main"])
            .current_dir(&nested)
            .status()
            .expect("git init");
        assert!(status.success());
        std::fs::write(nested.join("own.txt"), "own\n").expect("write");
        let (mut engine, _tmp) = test_engine();

        let reaction = engine
            .apply(Command::DiscardFile {
                worktree_path: repo.path().to_path_buf(),
                path: "clone".to_string(),
                is_untracked: true,
                confirmed: crate::git::ConfirmedEntry::File,
            })
            .expect("a keyed busy");

        let refused = finish_discard(&mut engine, reaction);
        assert!(
            matches!(refused, EventReaction::Status(ref s) if s.tone == StatusTone::Error),
            "refused"
        );
        assert!(nested.join(".git").exists() && nested.join("own.txt").exists());
    }

    /// A destructive discard answers with a busy status and finishes on a
    /// worker: drive it to its final.
    fn finish_discard(engine: &mut Engine, reaction: EventReaction) -> EventReaction {
        let EventReaction::Status(busy) = &reaction else {
            return reaction;
        };
        if busy.tone != crate::statusline::StatusTone::Busy {
            return reaction;
        }
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the delete reports");
            let done = matches!(event, crate::worker::WorkerEvent::StatusOpCompleted { .. });
            let processed = engine.process_worker_event(event);
            if done {
                return processed;
            }
        }
    }

    /// A test engine with a project whose checkout is `checkout`, so a change
    /// asked there runs under the project's own rule.
    fn engine_at_checkout(checkout: &std::path::Path) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p-checkout", &checkout.to_string_lossy()));
        (engine, tmp)
    }

    /// A change asked in a folder that is no agent's and no project's
    /// checkout runs no git there: dux cannot say what should be there.
    #[test]
    fn a_change_in_a_folder_no_agent_or_project_has_runs_no_git() {
        let repo = discard_test_repo();
        std::fs::write(repo.path().join("new.txt"), "x\n").expect("write");
        let (mut engine, _tmp) = test_engine();

        let reaction = engine
            .apply(Command::StageFile {
                worktree_path: repo.path().to_path_buf(),
                path: "new.txt".to_string(),
            })
            .expect("dispatched");
        let done = finish_discard(&mut engine, reaction);
        let EventReaction::Status(update) = done else {
            panic!("expected a refusal");
        };
        assert!(
            update.message.contains("no agent dux knows works in"),
            "{}",
            update.message
        );
        assert!(!staged_names(repo.path()).contains("new.txt"));
    }

    /// A create whose startup command kept no log, here because the agent was
    /// deleted while it ran, sends nobody to the startup command logs; one
    /// that kept its log does.
    #[test]
    fn a_create_whose_startup_command_kept_no_log_sends_nobody_to_it() {
        let final_of = |log_kept| {
            let outcome = crate::engine::CreateLaunchOutcome::StartupFailed {
                branch_name: "otter".to_string(),
                error: crate::status_text::StatusText::plain(
                    "Agent otter was deleted while its startup command was running.",
                ),
                log_kept,
                notes: None,
            };
            format!("{:?}", create_launch_final(&outcome, None))
        };

        assert!(
            !final_of(false).contains("startup command logs"),
            "{}",
            final_of(false)
        );
        assert!(
            final_of(true).contains("startup command logs"),
            "{}",
            final_of(true)
        );
    }

    /// A pull asked in a folder no agent or project checkout has pulls
    /// nothing there, as a push does not push: one answer for both.
    #[test]
    fn a_pull_in_a_folder_no_agent_or_project_has_runs_no_git() {
        let root = tempfile::tempdir().expect("tempdir");
        let run = |dir: &std::path::Path, args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir)
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        let origin = root.path().join("origin.git");
        run(
            root.path(),
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        let ahead = root.path().join("ahead");
        run(root.path(), &["clone", "-q", "origin.git", "ahead"]);
        run(
            &ahead,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "one",
            ],
        );
        run(&ahead, &["push", "-q", "origin", "HEAD:main"]);
        let behind = root.path().join("behind");
        run(
            root.path(),
            &["clone", "-q", origin.to_str().unwrap(), "behind"],
        );
        run(
            &ahead,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "two",
            ],
        );
        run(&ahead, &["push", "-q", "origin", "HEAD:main"]);
        let head = |dir: &std::path::Path| {
            let out = crate::git::test_support::git_command()
                .args(["rev-parse", "HEAD"])
                .current_dir(dir)
                .output()
                .expect("git rev-parse");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let before = head(&behind);
        let (mut engine, _tmp) = test_engine();

        engine
            .apply(Command::Pull {
                repo_path: behind.clone(),
                target: PullTarget::Session,
                busy_message: "Pulling...".into(),
                already_running_message: "Already pulling.".into(),
            })
            .expect("dispatched");
        let result = loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the pull reports");
            if let WorkerEvent::PullCompleted { result, .. } = event {
                break result;
            }
        };

        let refused = result.expect_err("the pull is refused");
        assert!(refused.contains("no agent dux knows works in"), "{refused}");
        assert_eq!(head(&behind), before);
    }

    fn staged_names(repo: &std::path::Path) -> String {
        let out = crate::git::test_support::git_command()
            .args(["diff", "--cached", "--name-only"])
            .current_dir(repo)
            .output()
            .expect("git diff");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A stage answers with its busy at once and stages on a worker; staging
    /// just the file ends on a cleared spinner, since the row moving says it.
    #[test]
    fn staging_a_file_runs_on_a_worker() {
        let repo = discard_test_repo();
        std::fs::write(repo.path().join("new.txt"), "x\n").expect("write");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::StageFile {
                worktree_path: repo.path().to_path_buf(),
                path: "new.txt".to_string(),
            })
            .expect("dispatched");
        assert!(
            matches!(&reaction, EventReaction::Status(s) if s.tone == StatusTone::Busy),
            "the stage answers with a busy, not a finished stage"
        );

        let done = finish_discard(&mut engine, reaction);
        assert!(matches!(done, EventReaction::ClearStatus(_)), "cleared");
        assert!(staged_names(repo.path()).contains("new.txt"));
    }

    /// A stage and then an unstage of the same file run in the order they
    /// were asked for, after a change to the worktree that was still running:
    /// neither touches git while it runs, and the unstage lands last.
    #[test]
    fn changes_to_one_worktree_run_in_the_order_asked() {
        let repo = discard_test_repo();
        std::fs::write(repo.path().join("new.txt"), "x\n").expect("write");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());
        let running = crate::changes_lane::ticket(repo.path()).wait();

        let stage = engine
            .apply(Command::StageFile {
                worktree_path: repo.path().to_path_buf(),
                path: "new.txt".to_string(),
            })
            .expect("stage");
        let unstage = engine
            .apply(Command::UnstageFile {
                worktree_path: repo.path().to_path_buf(),
                path: "new.txt".to_string(),
            })
            .expect("unstage");
        let key = |reaction: &EventReaction| match reaction {
            EventReaction::Status(update) => update.key.clone().expect("keyed"),
            _ => panic!("expected a busy"),
        };
        let (stage_key, unstage_key) = (key(&stage), key(&unstage));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !matches!(
                engine.worker_rx.try_recv(),
                Ok(crate::worker::WorkerEvent::StatusOpCompleted { .. })
            ),
            "a change ran while an earlier one held the worktree"
        );

        drop(running);
        let mut finished = Vec::new();
        while finished.len() < 2 {
            if let crate::worker::WorkerEvent::StatusOpCompleted { resolved } = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the changes report")
            {
                finished.push(resolved.key);
            }
        }
        assert_eq!(finished, [stage_key, unstage_key]);
        assert!(!staged_names(repo.path()).contains("new.txt"));
    }

    /// A folder staged through the command keeps the repository inside it out
    /// of the index, and the final says so rather than dropping the report.
    #[test]
    fn staging_a_folder_says_what_it_left_out() {
        let repo = discard_test_repo();
        let vendor = repo.path().join("vendor");
        std::fs::create_dir_all(vendor.join("lib")).expect("folder");
        std::fs::write(vendor.join("x.js"), "x\n").expect("write");
        let status = crate::test_git::fixture_git()
            .args(["init", "-q", "-b", "main"])
            .current_dir(vendor.join("lib"))
            .status()
            .expect("git init");
        assert!(status.success());
        std::fs::write(vendor.join("lib").join("own.txt"), "own\n").expect("write");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::StageFile {
                worktree_path: repo.path().to_path_buf(),
                path: "vendor".to_string(),
            })
            .expect("dispatched");

        match finish_discard(&mut engine, reaction) {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, StatusTone::Info);
                assert!(
                    update.message.contains("left out 1 nested repository"),
                    "{}",
                    update.message
                );
            }
            _ => panic!("expected an info final"),
        }
        assert!(staged_names(repo.path()).contains("vendor/x.js"));
    }

    /// An unstage git refuses ends on an error final naming the file.
    #[test]
    fn a_failed_unstage_ends_on_an_error_naming_the_file() {
        let (mut engine, tmp) = test_engine();
        let missing = tmp.path().join("no-repository-here");
        std::fs::create_dir_all(&missing).expect("folder");
        engine
            .projects
            .push(sample_project("p-missing", &missing.to_string_lossy()));

        let reaction = engine
            .apply(Command::UnstageFile {
                worktree_path: missing,
                path: "a.txt".to_string(),
            })
            .expect("dispatched");

        match finish_discard(&mut engine, reaction) {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, StatusTone::Error);
                assert!(
                    update.message.starts_with("Could not unstage \"a.txt\": "),
                    "{}",
                    update.message
                );
            }
            _ => panic!("expected an error final"),
        }
    }

    /// A folded folder is discarded whole, and the message says it was a
    /// folder: "deleted untracked file" about thirty thousand files is a lie
    /// about how much just went.
    #[test]
    fn discarding_an_untracked_folder_says_it_deleted_a_folder() {
        let repo = discard_test_repo();
        let folder = repo.path().join("node_modules/pkg");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("index.js"), "x\n").expect("write");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::DiscardFile {
                worktree_path: repo.path().to_path_buf(),
                path: "node_modules".to_string(),
                is_untracked: true,
                // Confirmed at three; one is there now, and one is what went.
                confirmed: crate::git::ConfirmedEntry::Folder { files: 3 },
            })
            .expect("apply");
        let reaction = finish_discard(&mut engine, reaction);

        match reaction {
            EventReaction::Status(update) => assert!(
                update.message.contains(
                    "Deleted the untracked files in \"node_modules/\" (1 file); files the repository ignores and repositories of their own inside it are kept."
                ),
                "{}",
                update.message
            ),
            _ => panic!("expected Info status reaction"),
        }
        assert!(!repo.path().join("node_modules").exists());
    }

    /// An empty `.git` directory does not make a folder a repository to git,
    /// so the message must not claim a history went with it.
    #[test]
    fn a_folder_that_only_looks_like_a_repository_is_reported_as_a_folder() {
        let repo = discard_test_repo();
        let folder = repo.path().join("lookalike");
        std::fs::create_dir_all(folder.join(".git")).expect("empty .git");
        std::fs::write(folder.join("a.js"), "a\n").expect("write");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::DiscardFile {
                worktree_path: repo.path().to_path_buf(),
                path: "lookalike".to_string(),
                is_untracked: true,
                confirmed: crate::git::ConfirmedEntry::Folder { files: 1 },
            })
            .expect("apply");
        let reaction = finish_discard(&mut engine, reaction);

        match reaction {
            EventReaction::Status(update) => {
                assert!(
                    update.message.contains("Deleted the untracked files in"),
                    "{}",
                    update.message
                );
                assert!(!update.message.contains("history"), "{}", update.message);
            }
            _ => panic!("expected Info status reaction"),
        }
    }

    /// A commit runs on a worker: a keyed busy at once, the preflight and
    /// `git commit` off the engine thread, and the final.
    #[test]
    fn a_commit_runs_on_a_worker_and_refuses_nothing_staged_in_its_final() {
        let repo = discard_test_repo();
        let (mut engine, _tmp) = engine_at_checkout(repo.path());
        let commit = |engine: &mut Engine| {
            let reaction = engine
                .apply(Command::CommitChanges {
                    worktree_path: repo.path().to_path_buf(),
                    message: "a real message".to_string(),
                    success_message: "Committed.".to_string(),
                })
                .expect("apply");
            assert!(
                matches!(&reaction, EventReaction::Status(s) if s.tone == StatusTone::Busy
                    && s.key.is_some()),
                "a keyed busy"
            );
            match finish_discard(engine, reaction) {
                EventReaction::Status(update) => update,
                _ => panic!("expected the commit's final"),
            }
        };

        let refused = commit(&mut engine);
        assert_eq!(refused.tone, StatusTone::Error);
        assert_eq!(refused.message, COMMIT_NOTHING_STAGED);

        std::fs::write(repo.path().join("b.txt"), "b\n").expect("write");
        let added = crate::git::test_support::git_command()
            .args(["add", "b.txt"])
            .current_dir(repo.path())
            .status()
            .expect("git add");
        assert!(added.success());
        let landed = commit(&mut engine);
        assert_eq!(landed.tone, StatusTone::Info, "{}", landed.message);
        assert_eq!(landed.message, "Committed.");
    }

    /// A file's discard, classified live, runs entirely on a worker: the
    /// engine answers at once with a keyed busy, the final follows, and then
    /// the surfaces are told to read the changed files again.
    #[test]
    fn a_live_file_discard_runs_on_a_worker_then_reloads_the_changes() {
        let repo = discard_test_repo();
        let file = repo.path().join("a.txt");
        std::fs::write(&file, "edited\n").expect("edit");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::DiscardFileLive {
                worktree_path: repo.path().to_path_buf(),
                path: "a.txt".to_string(),
            })
            .expect("apply");
        let EventReaction::Status(busy) = &reaction else {
            panic!("expected a busy status");
        };
        assert_eq!(busy.tone, StatusTone::Busy);
        assert!(busy.key.is_some(), "keyed, so its final replaces it");

        let finished = finish_discard(&mut engine, reaction);
        assert!(
            matches!(&finished, EventReaction::Status(s) if s.tone == StatusTone::Info
                && s.message.contains("Discarded unstaged changes to \"a.txt\"")),
            "the discard's final"
        );
        let next = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the reload follows");
        assert!(matches!(
            engine.process_worker_event(next),
            EventReaction::ReloadChangedFiles
        ));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original\n");
    }

    /// The person discards a file's changes in the terminal UI's Changes pane,
    /// and the drive dies while git runs: the discard ends with the sentence
    /// about the drive, and once the drive answers again how it ended replaces
    /// that sentence under the same key.
    #[test]
    fn a_discard_whose_drive_dies_while_git_runs_ends_with_an_answer() {
        let repo = discard_test_repo();
        let file = repo.path().join("a.txt");
        std::fs::write(&file, "edited\n").expect("edit");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());
        let mut hangs = crate::folder_wait::GitHangs::at(repo.path());
        let reaction = engine
            .apply(Command::DiscardFileLive {
                worktree_path: repo.path().to_path_buf(),
                path: "a.txt".to_string(),
            })
            .expect("apply");
        let EventReaction::Status(busy) = &reaction else {
            panic!("expected a busy status");
        };
        let key = busy.key.clone().expect("keyed");
        // The discard reaches git, which hangs, before the drive goes silent.
        hangs.wait_for_git();
        let dead = crate::folder_wait::silence(repo.path());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let ended = loop {
            dead.pass_the_wait();
            if let Ok(WorkerEvent::StatusOpCompleted { resolved }) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(100))
            {
                break resolved;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the discard stayed busy"
            );
        };
        drop((dead, hangs));
        assert_eq!(ended.key, key);
        let EventReaction::Status(said) = ended.into_reaction() else {
            panic!("a final with a sentence");
        };
        assert!(
            said.message
                .contains("stopped answering while dux was discarding the changes to"),
            "{}",
            said.message
        );
        let late = loop {
            if let WorkerEvent::PollerStatus(status) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(15))
                .expect("the discard says how it ended")
            {
                break status;
            }
        };
        assert_eq!(late.key.as_deref(), Some(key.as_str()), "{}", late.message);
        assert!(
            late.message.contains("dux finished discarding"),
            "{}",
            late.message
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original\n");
    }

    /// A discard dux stopped waiting for on a dead drive still holds the
    /// worktree and its turn in the worktree's lane until git has ended.
    fn a_given_up_discard_holds_the_worktree_until_git_ends(
        command: impl FnOnce(&std::path::Path) -> Command,
    ) {
        let repo = discard_test_repo();
        let (mut engine, _tmp) = engine_at_checkout(repo.path());
        let mut hangs = crate::folder_wait::GitHangs::at(repo.path());
        let reaction = engine.apply(command(repo.path())).expect("apply");
        assert!(
            matches!(&reaction, EventReaction::Status(s) if s.tone == StatusTone::Busy),
            "a busy"
        );
        hangs.wait_for_git();
        let dead = crate::folder_wait::silence(repo.path());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            dead.pass_the_wait();
            if let Ok(WorkerEvent::StatusOpCompleted { .. }) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(100))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the discard stayed busy"
            );
        }
        drop(dead);
        assert!(
            !engine.worktree_ops().holders(repo.path()).is_empty(),
            "the worktree was let go while git still ran"
        );
        assert!(
            crate::changes_lane::try_turn(repo.path()).is_none(),
            "the next change could start while git still ran"
        );
        drop(hangs);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !engine.worktree_ops().holders(repo.path()).is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the worktree stayed held after git ended"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(crate::changes_lane::try_turn(repo.path()).is_some());
    }

    #[test]
    fn a_given_up_file_discard_holds_the_worktree_until_git_ends() {
        a_given_up_discard_holds_the_worktree_until_git_ends(|repo| {
            std::fs::write(repo.join("a.txt"), "edited\n").expect("edit");
            Command::DiscardFileLive {
                worktree_path: repo.to_path_buf(),
                path: "a.txt".to_string(),
            }
        });
    }

    #[test]
    fn a_given_up_folder_discard_holds_the_worktree_until_git_ends() {
        a_given_up_discard_holds_the_worktree_until_git_ends(|repo| {
            std::fs::create_dir_all(repo.join("scratch")).expect("folder");
            std::fs::write(repo.join("scratch/x.txt"), "x\n").expect("write");
            Command::DiscardFile {
                worktree_path: repo.to_path_buf(),
                path: "scratch".to_string(),
                is_untracked: true,
                confirmed: crate::git::ConfirmedEntry::Folder { files: 1 },
            }
        });
    }

    #[test]
    fn discard_file_deletes_untracked_file() {
        let repo = discard_test_repo();
        let untracked = repo.path().join("new.txt");
        std::fs::write(&untracked, "scratch\n").expect("write untracked");
        let (mut engine, _tmp) = engine_at_checkout(repo.path());

        let reaction = engine
            .apply(Command::DiscardFile {
                worktree_path: repo.path().to_path_buf(),
                path: "new.txt".to_string(),
                is_untracked: true,
                confirmed: crate::git::ConfirmedEntry::File,
            })
            .expect("apply");
        let reaction = finish_discard(&mut engine, reaction);

        match reaction {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, StatusTone::Info);
                assert!(
                    update
                        .message
                        .contains("Deleted untracked file \"new.txt\"")
                );
            }
            _ => panic!("expected Info status reaction"),
        }
        assert!(!untracked.exists(), "untracked file should be deleted");
    }

    // Terminal reorder and placement tests.

    use crate::config::{MacroEntry, MacroSurface};
    use crate::pty::PtyClient;

    /// Spawn a `cat -v` PTY in raw mode, a live client for a terminal entry.
    fn spawn_cat_v_pty() -> PtyClient {
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        std::thread::sleep(std::time::Duration::from_millis(250));
        client
    }

    /// Register a companion terminal directly in the map for reorder tests, with a
    /// deliberately scrambled `sort_order` so a passing test proves the reorder
    /// (not the insertion order) set the field.
    fn insert_terminal(engine: &mut Engine, id: &str, sort_order: u64) {
        use crate::model::{CompanionTerminal, TerminalOwner};
        engine.companion_terminals.insert(
            id.to_string(),
            CompanionTerminal {
                owner: TerminalOwner::Session("s1".to_string()),
                label: id.to_string(),
                foreground_cmd: None,
                client: spawn_cat_v_pty(),
                sort_order,
                created_at: chrono::Utc::now(),
            },
        );
    }

    #[test]
    fn reorder_terminals_stamps_sort_order_to_full_set_order() {
        let (mut engine, _tmp) = test_engine();
        // Three terminals whose stored sort_order does not match the requested one.
        insert_terminal(&mut engine, "term-1", 99);
        insert_terminal(&mut engine, "term-2", 5);
        insert_terminal(&mut engine, "term-3", 42);

        engine
            .apply(Command::ReorderTerminals {
                terminal_ids: vec!["term-3".into(), "term-1".into(), "term-2".into()],
            })
            .expect("apply");

        // Each terminal's sort_order is now its index in the requested order.
        assert_eq!(engine.companion_terminals["term-3"].sort_order, 0);
        assert_eq!(engine.companion_terminals["term-1"].sort_order, 1);
        assert_eq!(engine.companion_terminals["term-2"].sort_order, 2);
    }

    #[test]
    fn reorder_terminals_rejects_incomplete_set() {
        let (mut engine, _tmp) = test_engine();
        insert_terminal(&mut engine, "term-1", 0);
        insert_terminal(&mut engine, "term-2", 1);

        // Only one of the two terminals, or an unknown id, is a stale list.
        for terminal_ids in [vec!["term-1".into()], vec![String::new()]] {
            let err = engine
                .apply(Command::ReorderTerminals { terminal_ids })
                .map(|_| ())
                .expect_err("incomplete set must error");
            let reasoned = crate::answer::reason_of(&err);
            assert_eq!(
                (reasoned.reason, reasoned.subject),
                (
                    crate::answer::Reason::Changed,
                    Some(crate::answer::Subject::List)
                ),
                "{err}"
            );
        }
        // The rejected reorder left the stored order untouched.
        assert_eq!(engine.companion_terminals["term-1"].sort_order, 0);
        assert_eq!(engine.companion_terminals["term-2"].sort_order, 1);
    }

    #[test]
    fn reorder_terminals_rejects_duplicate_or_no_ids_as_invalid() {
        let (mut engine, _tmp) = test_engine();
        insert_terminal(&mut engine, "term-1", 0);
        insert_terminal(&mut engine, "term-2", 1);

        for terminal_ids in [vec!["term-1".into(), "term-1".into()], Vec::new()] {
            let err = engine
                .apply(Command::ReorderTerminals { terminal_ids })
                .map(|_| ())
                .expect_err("a malformed order must error");
            let reasoned = crate::answer::reason_of(&err);
            assert_eq!(
                (reasoned.reason, reasoned.subject),
                (crate::answer::Reason::Invalid, None),
                "{err}"
            );
        }
        assert_eq!(engine.companion_terminals["term-1"].sort_order, 0);
        assert_eq!(engine.companion_terminals["term-2"].sort_order, 1);
    }

    #[test]
    fn reorder_terminal_row_tabs_tells_a_malformed_order_from_a_changed_list() {
        use crate::answer::{Reason, Subject};
        let (mut engine, _tmp) = test_engine();
        let row = engine.terminal_rows.open(
            crate::model::TerminalOwner::Project("p1".to_string()),
            "term-1",
            0,
            None,
        );
        engine
            .terminal_rows
            .get_mut(&row)
            .expect("the row is open")
            .tabs = vec!["term-1".into(), "term-2".into()];

        for terminal_ids in [vec!["term-1".into(), "term-1".into()], Vec::new()] {
            let err = engine
                .apply(Command::ReorderTerminalRowTabs {
                    row_id: row.clone(),
                    terminal_ids,
                })
                .map(|_| ())
                .expect_err("a malformed order must error");
            let reasoned = crate::answer::reason_of(&err);
            assert_eq!(
                (reasoned.reason, reasoned.subject),
                (Reason::Invalid, None),
                "{err}"
            );
        }

        let err = engine
            .apply(Command::ReorderTerminalRowTabs {
                row_id: row.clone(),
                terminal_ids: vec!["term-1".into()],
            })
            .map(|_| ())
            .expect_err("an order of another list must error");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (Reason::Changed, Some(Subject::List)),
            "{err}"
        );
    }

    #[test]
    fn place_terminal_in_list_anchors_a_list_row_and_refuses_the_rest() {
        let (mut engine, _tmp) = test_engine();
        insert_terminal(&mut engine, "term-own", 0);
        insert_terminal(&mut engine, "term-project", 1);
        engine
            .companion_terminals
            .get_mut("term-project")
            .expect("inserted")
            .owner = crate::model::TerminalOwner::Project("p1".to_string());
        engine.terminal_rows.open(
            crate::model::TerminalOwner::Project("p1".to_string()),
            "term-project",
            1,
            None,
        );

        engine
            .apply(Command::PlaceTerminalInList {
                terminal_id: "term-project".into(),
                after_agent: Some("s1".into()),
            })
            .expect("a project terminal is a list row");
        assert_eq!(engine.terminal_list_after("term-project"), Some("s1"));

        let err = engine
            .apply(Command::PlaceTerminalInList {
                terminal_id: "term-own".into(),
                after_agent: None,
            })
            .map(|_| ())
            .expect_err("an agent's own terminal is not a list row");
        assert!(
            err.to_string().contains("belongs to an agent"),
            "err: {err}"
        );

        let err = engine
            .apply(Command::PlaceTerminalInList {
                terminal_id: "term-gone".into(),
                after_agent: None,
            })
            .map(|_| ())
            .expect_err("an unknown terminal is refused");
        assert!(err.to_string().contains("no longer running"), "err: {err}");
    }

    /// A terminal or a terminal row that is not open is refused as unknown,
    /// naming which.
    #[test]
    fn a_terminal_or_row_that_is_not_open_is_refused_as_unknown() {
        use crate::answer::{Reason, Subject};
        let (mut engine, _tmp) = test_engine();
        for (command, subject) in [
            (
                Command::PlaceTerminalInList {
                    terminal_id: "term-gone".into(),
                    after_agent: None,
                },
                Subject::Terminal,
            ),
            (
                Command::DeleteTerminalRow {
                    row_id: "trow-gone".into(),
                    force: false,
                },
                Subject::TerminalRow,
            ),
            (
                Command::ReorderTerminalRowTabs {
                    row_id: "trow-gone".into(),
                    terminal_ids: vec!["term-gone".into()],
                },
                Subject::TerminalRow,
            ),
            (
                Command::ReorderAgentTabs {
                    session_id: "ghost".into(),
                    tab_ids: vec!["t-gone".into()],
                },
                Subject::Session,
            ),
        ] {
            let err = engine
                .apply(command)
                .map(|_| ())
                .expect_err("nothing of it is open");
            let reasoned = crate::answer::reason_of(&err);
            assert_eq!(
                (reasoned.reason, reasoned.subject),
                (Reason::Unknown, Some(subject)),
                "{err}"
            );
        }
    }

    // Macro update tests.

    #[test]
    fn update_macros_adopts_into_engine_config_and_writes_through_queue() {
        let (mut engine, _tmp) = test_engine();
        let mut macros = crate::config::MacrosConfig::default();
        macros.entries.insert(
            "greet".to_string(),
            MacroEntry {
                text: "hi".to_string(),
                surface: MacroSurface::Both,
            },
        );

        let reaction = engine
            .apply(Command::UpdateMacros {
                macros: macros.clone(),
            })
            .expect("apply");
        // Eager save reports synchronously.
        match reaction {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, StatusTone::Info);
                assert!(
                    update.message.contains("Saved 1 macro"),
                    "got: {}",
                    update.message
                );
            }
            _ => panic!("expected Info status reaction"),
        }
        // The engine adopted the new macros immediately so the ViewModel refreshes.
        assert!(engine.config.macros.entries.contains_key("greet"));
        // The eager save lands on disk through the queue.
        engine.config_writer.flush();
        let written = std::fs::read_to_string(&engine.paths.config_path).expect("read back");
        assert!(written.contains("greet"), "macro persisted: {written}");
    }

    #[test]
    fn update_macros_leaves_memory_and_the_file_as_they_were_when_the_write_fails() {
        // A failed write leaves memory as the file has it, and the existing
        // config file intact (the atomic temp-file-then-rename primitive never
        // truncates or partially-writes the real file on failure).
        let (mut engine, _tmp) = test_engine();

        // Seed a known-good, parseable config on disk so we can prove a failed
        // write does not corrupt or truncate it.
        let original = "[defaults]\nprovider = \"claude\"\n\n[env]\nSEED = \"keep-me\"\n";
        std::fs::write(&engine.paths.config_path, original).expect("seed config");

        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        let mut macros = crate::config::MacrosConfig::default();
        macros.entries.insert(
            "greet".to_string(),
            MacroEntry {
                text: "hi".to_string(),
                surface: MacroSurface::Both,
            },
        );

        let reaction = engine
            .apply(Command::UpdateMacros { macros })
            .expect("apply");
        match reaction {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, StatusTone::Error);
                assert!(
                    update.message.starts_with("The macros were not saved: "),
                    "got: {}",
                    update.message
                );
            }
            _ => panic!("expected Error status reaction"),
        }
        assert!(!engine.config.macros.entries.contains_key("greet"));
        assert_eq!(engine.declined, Some(crate::wire::NotMade::Failed));

        // The on-disk file is byte-for-byte the original (not truncated, emptied,
        // or partially overwritten) and still parses as valid config.
        let on_disk = std::fs::read_to_string(&engine.paths.config_path).expect("read back");
        assert_eq!(
            on_disk, original,
            "a failed write must leave config.toml untouched"
        );
        let parsed: crate::config::Config = toml::from_str(&on_disk).expect("config still valid");
        assert_eq!(parsed.env.get("SEED").map(String::as_str), Some("keep-me"));
        assert!(
            !parsed.macros.entries.contains_key("greet"),
            "the failed write must not have leaked the new macro to disk"
        );
    }

    // Changed-files watch tests.

    /// A temp git repo with one STAGED change (`staged.txt` added to the index)
    /// and one UNSTAGED change (`unstaged.txt` is a new, untracked file) so a
    /// `changed_files` read returns a non-empty entry in each list.
    fn watch_test_repo() -> crate::test_scratch::ScratchDir {
        let dir = crate::test_scratch::ScratchDir::new();
        let run = |args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("base.txt"), "base\n").expect("write base");
        run(&["add", "base.txt"]);
        run(&["commit", "-q", "-m", "init"]);
        // Staged: a new file added to the index.
        std::fs::write(dir.path().join("staged.txt"), "staged\n").expect("write staged");
        run(&["add", "staged.txt"]);
        // Unstaged: a new untracked file (never added).
        std::fs::write(dir.path().join("unstaged.txt"), "unstaged\n").expect("write unstaged");
        dir
    }

    fn session_in_repo(id: &str, repo: &std::path::Path) -> crate::model::AgentSession {
        let mut session = sample_session(id, "p1", id);
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.to_string_lossy().into_owned();
        session
    }

    fn sample_changed_file(path: &str) -> crate::model::ChangedFile {
        crate::model::ChangedFile {
            status: "M".to_string(),
            path: path.to_string(),
            additions: 1,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind: crate::model::ChangedFileKind::File,
            non_utf8_name: false,
        }
    }

    /// Block on the engine's worker channel for the next `ChangedFilesReady`
    /// event (the one-shot refresh worker sends exactly one), then feed it back
    /// through `process_worker_event` so the engine adopts the computed lists,
    /// exactly what the actor loop / TUI drain does. Panics if no such event
    /// arrives within a few seconds.
    fn drain_changed_files_refresh(engine: &mut Engine) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let event = engine
                .worker_rx
                .recv_timeout(remaining)
                .expect("ChangedFilesReady within deadline");
            if matches!(event, WorkerEvent::ChangedFilesReady { .. }) {
                engine.process_worker_event(event);
                return;
            }
        }
    }

    #[test]
    fn set_watched_session_records_id_clears_lists_and_returns_path() {
        let repo = watch_test_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        // Seed stale lists so we can prove the cheap set EMPTIES them (the
        // watched_session_id invariant: never show the previous watch's files).
        engine.staged_files = vec![sample_changed_file("stale.txt")];
        engine.unstaged_files = vec![sample_changed_file("stale.txt")];

        let path = engine.set_watched_session(Some("s1"));

        // Cheap: no git ran, the lists are EMPTY, and the worktree is returned.
        assert_eq!(path.as_deref(), Some(repo.path()));
        assert_eq!(engine.watched_session_id.as_deref(), Some("s1"));
        assert!(engine.staged_files.is_empty());
        assert!(engine.unstaged_files.is_empty());
        // The poller's shared watched-worktree handle now points at the repo.
        assert_eq!(
            engine.watched_worktree.lock().unwrap().as_deref(),
            Some(repo.path())
        );
    }

    #[test]
    fn set_watched_session_none_clears_everything_and_returns_none() {
        let repo = watch_test_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        engine.staged_files = vec![sample_changed_file("a.txt")];

        let path = engine.set_watched_session(None);

        assert!(path.is_none());
        assert!(engine.watched_session_id.is_none());
        assert!(engine.staged_files.is_empty());
        assert!(engine.unstaged_files.is_empty());
        assert!(engine.watched_worktree.lock().unwrap().is_none());
    }

    #[test]
    fn set_watched_session_unknown_id_clears_and_returns_none() {
        let repo = watch_test_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let _ = engine.set_watched_session(Some("s1"));
        engine.staged_files = vec![sample_changed_file("a.txt")];

        // A stale/unknown id must clear (so it never shows another session's files).
        let path = engine.set_watched_session(Some("ghost"));

        assert!(path.is_none());
        assert!(engine.watched_session_id.is_none());
        assert!(engine.staged_files.is_empty());
        assert!(engine.unstaged_files.is_empty());
        assert!(engine.watched_worktree.lock().unwrap().is_none());
    }

    #[test]
    fn spawn_changed_files_refresh_emits_ready_with_computed_lists() {
        let repo = watch_test_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        // Arm the watch (cheap) so the ChangedFilesReady drain accepts the event.
        let path = engine.set_watched_session(Some("s1")).expect("path");

        engine.spawn_changed_files_refresh(path);

        // The one-shot worker posts ChangedFilesReady tagged with the worktree.
        let event = crate::engine::test_support::recv_changed_files_ready(&mut engine);
        match event {
            WorkerEvent::ChangedFilesReady {
                outcome, worktree, ..
            } => {
                let (staged, unstaged) = outcome.expect("git read the worktree");
                assert_eq!(worktree.as_path(), repo.path());
                assert!(staged.iter().any(|f| f.path == "staged.txt"), "{staged:?}");
                assert!(
                    unstaged.iter().any(|f| f.path == "unstaged.txt"),
                    "{unstaged:?}"
                );
            }
            _ => panic!("expected ChangedFilesReady"),
        }
    }

    #[test]
    fn watch_command_arms_watch_and_queues_refresh_worker() {
        let repo = watch_test_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));

        let reaction = engine
            .apply(Command::WatchChangedFiles {
                session_id: Some("s1".to_string()),
            })
            .expect("apply");
        // The actor thread did only the cheap set + spawn: Nothing, watch armed,
        // lists EMPTY (population is now async via the worker, not inline).
        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.watched_session_id.as_deref(), Some("s1"));
        assert!(engine.staged_files.is_empty());
        assert!(engine.unstaged_files.is_empty());

        // The off-thread worker computed and queued the lists; draining it (as
        // the actor loop would) populates the engine.
        drain_changed_files_refresh(&mut engine);
        assert!(engine.staged_files.iter().any(|f| f.path == "staged.txt"));
        assert!(
            engine
                .unstaged_files
                .iter()
                .any(|f| f.path == "unstaged.txt")
        );
    }

    #[test]
    fn changed_files_empty_before_watch_populated_after_drain() {
        let repo = watch_test_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));

        // Before the watch the engine carries empty lists and no watched id,
        // exactly what the web saw (the pane showed nothing).
        assert!(engine.staged_files.is_empty());
        assert!(engine.unstaged_files.is_empty());
        assert!(engine.watched_session_id.is_none());

        // The command arms the watch (id visible immediately) but population is
        // now async: the watched id is set with EMPTY lists until the worker
        // event drains.
        engine
            .apply(Command::WatchChangedFiles {
                session_id: Some("s1".to_string()),
            })
            .expect("apply");
        assert_eq!(engine.watched_session_id.as_deref(), Some("s1"));
        assert!(engine.staged_files.is_empty());
        assert!(engine.unstaged_files.is_empty());

        // After the worker lands the lists are populated and still tagged.
        drain_changed_files_refresh(&mut engine);
        assert_eq!(engine.watched_session_id.as_deref(), Some("s1"));
        assert!(engine.staged_files.iter().any(|f| f.path == "staged.txt"));
        assert!(
            engine
                .unstaged_files
                .iter()
                .any(|f| f.path == "unstaged.txt")
        );
    }

    // Project refresh tests.

    fn refresh_test_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "test"]);
        run(&["config", "user.email", "t@t"]);
        std::fs::write(dir.path().join("tracked.txt"), "base\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-m", "base"]);
        dir
    }

    fn git_ok(cwd: &std::path::Path, args: &[&str]) {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A dirty tracked file does not block the refresh: git fast-forwards when
    /// nothing conflicts.
    #[test]
    fn project_refresh_proceeds_with_dirty_checkout() {
        let repo = refresh_test_repo();
        let bare = tempfile::tempdir().unwrap();
        git_ok(bare.path(), &["init", "--bare", "-b", "main"]);
        git_ok(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git_ok(repo.path(), &["push", "origin", "main"]);
        // Dirt in the tracked files must not abort the refresh.
        std::fs::write(repo.path().join("tracked.txt"), "dirty\n").unwrap();

        let outcome = run_project_refresh(
            repo.path(),
            Some("main".to_string()),
            &crate::checkout_move::CheckoutMoveGuard::default(),
            Some(std::time::Duration::from_secs(60)),
        )
        .expect("a dirty checkout must not block the refresh");
        match outcome {
            PullOutcome::Pulled { current_branch, .. } => {
                assert_eq!(current_branch.as_deref(), Some("main"));
            }
            other @ PullOutcome::NoOrigin { .. } => panic!("expected Pulled, got {other:?}"),
        }
    }

    /// A local-only repo is "nothing to pull", not a failure, and the current
    /// branch is still re-read so the sidebar stays fresh.
    #[test]
    fn project_refresh_without_origin_is_nothing_to_pull_info() {
        let repo = refresh_test_repo();

        let outcome = run_project_refresh(
            repo.path(),
            Some("main".to_string()),
            &crate::checkout_move::CheckoutMoveGuard::default(),
            Some(std::time::Duration::from_secs(60)),
        )
        .expect("no origin must not be an error");
        match &outcome {
            PullOutcome::NoOrigin { current_branch, .. } => {
                assert_eq!(current_branch.as_deref(), Some("main"));
            }
            other @ PullOutcome::Pulled { .. } => panic!("expected NoOrigin, got {other:?}"),
        }

        // The op maps the no-origin outcome to an INFO final.
        let op = project_refresh_status_op("Refreshing...".to_string().into(), "demo");
        let resolved = op.resolve(&Ok(outcome));
        match resolved.outcome {
            crate::engine::Final::Message { tone, text, .. } => {
                assert_eq!(tone, StatusTone::Info);
                assert!(text.contains("no origin remote"), "got: {text}");
            }
            other @ crate::engine::Final::Clear => {
                panic!("expected a message final, got {other:?}")
            }
        }
    }

    /// Catches both the old error tone and over-softening to info: a failed
    /// refresh resolves as a WARNING that says the project continues from the
    /// local branch state.
    #[test]
    fn project_refresh_pull_failure_resolves_warning_not_error() {
        let repo = refresh_test_repo();
        git_ok(
            repo.path(),
            &["remote", "add", "origin", "/nonexistent/dux-test-origin"],
        );

        let result = run_project_refresh(
            repo.path(),
            Some("main".to_string()),
            &crate::checkout_move::CheckoutMoveGuard::default(),
            Some(std::time::Duration::from_secs(60)),
        );
        assert!(result.is_err(), "the pull must fail");

        let op = project_refresh_status_op("Refreshing...".to_string().into(), "demo");
        let resolved = op.resolve(&result);
        match resolved.outcome {
            crate::engine::Final::Message { tone, text, .. } => {
                assert_eq!(tone, StatusTone::Warning, "got: {text}");
                assert!(
                    text.contains("Continuing from the local branch state"),
                    "got: {text}"
                );
            }
            other @ crate::engine::Final::Clear => {
                panic!("expected a message final, got {other:?}")
            }
        }
    }

    #[test]
    fn saved_env_vars_message_counts_the_variables() {
        assert_eq!(
            saved_global_env_message(1),
            "Saved 1 global environment variable. New agents and terminals will receive it \
             unless a project overrides the same key."
        );
        assert_eq!(
            saved_global_env_message(3),
            "Saved 3 global environment variables. New agents and terminals will receive them \
             unless a project overrides the same key."
        );
    }

    #[test]
    fn saved_macros_message_counts_the_macros() {
        assert_eq!(saved_macros_message(1), "Saved 1 macro.");
        assert_eq!(saved_macros_message(3), "Saved 3 macros.");
    }

    /// An agent started in the person's own worktree starts a new conversation,
    /// for a CLI dux tracks and for one it does not, where adopting a worktree
    /// dux made in the same folder would continue the conversation there.
    #[test]
    fn an_agent_in_the_persons_worktree_starts_a_new_conversation() {
        use crate::model::{ConversationStart, ProviderKind};
        let (mut engine, _tmp) = crate::engine::test_support::test_engine();
        engine.config.providers.commands.insert(
            "untracked".to_string(),
            crate::config::ProviderCommandConfig {
                command: "untracked".to_string(),
                resume_args: Some(vec!["--continue".to_string()]),
                ..Default::default()
            },
        );
        let worktree = tempfile::tempdir().expect("worktree dir");
        for provider in ["claude", "untracked"] {
            let mut project = crate::engine::test_support::sample_project(
                "p1",
                worktree.path().to_string_lossy().as_ref(),
            );
            project.default_provider = ProviderKind::new(provider);
            let adopted = CreateAgentRequest::ExistingManagedWorktree {
                project: project.clone(),
                worktree_path: worktree.path().to_path_buf(),
                branch_name: "main".to_string(),
                custom_name: None,
            };
            assert_eq!(
                engine.create_resume_start(&adopted),
                ConversationStart::Resume,
                "{provider}: adopting the same folder continues"
            );
            let persons = CreateAgentRequest::ExternalWorktree {
                project,
                worktree_path: worktree.path().to_path_buf(),
                branch_name: "main".to_string(),
                custom_name: None,
                agents: Vec::new(),
                projects: Vec::new(),
            };
            assert_eq!(
                engine.create_resume_start(&persons),
                ConversationStart::Fresh,
                "{provider}"
            );
        }
    }

    /// A create worker that fails unexpectedly while starting an agent in the
    /// person's own worktree says the worktree was left as it was; one in a
    /// worktree dux made says nothing about the person's.
    #[test]
    fn a_create_worker_failure_in_the_persons_worktree_says_it_was_left_as_it_was() {
        let worktree = tempfile::tempdir().expect("worktree dir");
        let project = crate::engine::test_support::sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        );
        let said = |request: &CreateAgentRequest| match create_worker_panic_event(
            request,
            "op-1".to_string(),
        )("boom".to_string())
        {
            WorkerEvent::CreateAgentFailed { message, .. } => message.message().to_string(),
            other => panic!("not a create failure: {other:?}"),
        };
        let persons = said(&CreateAgentRequest::ExternalWorktree {
            project: project.clone(),
            worktree_path: worktree.path().to_path_buf(),
            branch_name: "main".to_string(),
            custom_name: None,
            agents: Vec::new(),
            projects: Vec::new(),
        });
        assert!(persons.contains("boom"), "{persons}");
        assert!(
            persons.ends_with(&format!(
                ". Your worktree {} was left as it was.",
                crate::home_path::shorten_home(worktree.path())
            )),
            "{persons}"
        );
        let adopted = said(&CreateAgentRequest::ExistingManagedWorktree {
            project,
            worktree_path: worktree.path().to_path_buf(),
            branch_name: "main".to_string(),
            custom_name: None,
        });
        assert!(!adopted.contains("Your worktree"), "{adopted}");
    }
}
