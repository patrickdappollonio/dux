//! The engine's half of cloning a repository as a project with its first
//! agent: see [`crate::clone_project`] for the whole flow.

use std::path::PathBuf;
use std::time::Duration;

use super::{Command, Engine, EventReaction, InFlightKey, StatusUpdate};
use crate::clone_project::{
    CloneJob, CloneMode, CloneOutcome, CloneRequest, ClonedProject, ClonedRepository, PendingClone,
    PullRequestJob,
};
use crate::pr_reference::PullRequestCloneTarget;
use crate::status_text::StatusText;
use crate::worker::CreateAgentRequest;

/// Who asked for a clone, which decides who drives its follow-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneAskedBy {
    /// A browser asked; the web layer drives the follow-up.
    Browser,
    /// Another surface asked; whoever drains the worker event drives it.
    OtherSurface,
}

/// The repository a clone is of, as lowercased `host/owner/repo`, so two clones
/// of it cannot run at once; `None` for an address with no host or repository.
fn clone_repository_key(
    offer: Option<&crate::pr_reference::PullRequestCloneOffer>,
    url: &str,
) -> Option<String> {
    let named = match offer {
        Some(offer) => Some((offer.host.clone(), offer.owner_repo.clone())),
        None => {
            crate::git::parse_remote_address(url).map(|remote| (remote.host, remote.owner_repo))
        }
    };
    named.map(|(host, owner_repo)| format!("{}/{}", host.to_lowercase(), owner_repo.to_lowercase()))
}

/// The busy a clone or add shows while it runs.
fn clone_busy_message(
    offer: Option<&crate::pr_reference::PullRequestCloneOffer>,
    mode: CloneMode,
    address: &str,
    destination: &std::path::Path,
) -> StatusText {
    if let (Some(offer), CloneMode::AddExisting) = (offer, mode) {
        crate::status_text![
            "Adding ",
            n(destination.display()),
            " as a project for pull request ",
            n(format!("#{}", offer.number)),
            "..."
        ]
    } else {
        crate::status_text![
            "Cloning ",
            n(address),
            " into ",
            n(destination.display()),
            "..."
        ]
    }
}

/// What a clone or add says when its worker panicked.
fn clone_panicked_message(mode: CloneMode, destination: &std::path::Path) -> StatusText {
    match mode {
        CloneMode::Clone => StatusText::from(
            "The clone worker stopped unexpectedly, so the clone may not have \
             finished. Nothing was added to the workspace.",
        ),
        CloneMode::AddExisting => crate::status_text![
            "The worker adding ",
            n(destination.display()),
            " as a project stopped unexpectedly. Nothing was added to the \
             workspace, and the folder was not changed."
        ],
    }
}

/// What a clone or add says when its folder could not be added as a project:
/// what is still on disk, and that no agent was created.
fn clone_not_added_message(
    mode: CloneMode,
    address: &str,
    path: &str,
    reason: &StatusText,
) -> StatusText {
    match mode {
        CloneMode::Clone => crate::status_text![
            "Cloned ",
            n(address),
            " into ",
            n(path),
            ", but couldn't add it as a project: ",
            reason.clone(),
            " The clone is still there, and no agent was created."
        ],
        CloneMode::AddExisting => crate::status_text![
            "Couldn't add ",
            n(path),
            " as a project: ",
            reason.clone(),
            " The folder is untouched, and no agent was created."
        ],
    }
}

/// The create a ready clone hands its agent to, and that create's busy. A pull
/// request's agent is created under the usual pull request rules, which decide
/// about a branch of that name and about a review copy.
fn clone_agent_request(
    done: &ClonedProject,
    project: &crate::model::Project,
    review_copy: crate::worker::ReviewCopyConsent,
    cloned: &crate::clone_project::ClonedFor,
) -> (CreateAgentRequest, StatusText) {
    match &done.cloned.pull_request {
        Some(pull_request) => (
            CreateAgentRequest::PullRequest {
                project: project.clone(),
                host: pull_request.target.host.clone(),
                owner_repo: pull_request.target.owner_repo.clone(),
                number: pull_request.target.number,
                title: pull_request.title.clone(),
                state: pull_request.state.clone(),
                head_branch: pull_request.head_branch.clone(),
                custom_name: Some(done.agent_name.clone()),
                use_existing_branch: false,
                review_copy,
                ask_id: None,
                agents: Vec::new(),
                cloned: Some(cloned.clone()),
            },
            crate::status_text![
                "Creating a new agent worktree ",
                q(&done.agent_name),
                " from PR ",
                n(format!("#{}", pull_request.target.number)),
                " for project ",
                q(project.name),
                " and launching a fresh session..."
            ],
        ),
        None => (
            CreateAgentRequest::NewProject {
                project: project.clone(),
                custom_name: Some(done.agent_name.clone()),
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: Some(cloned.clone()),
            },
            crate::status_text![
                "Creating agent ",
                q(&done.agent_name),
                " in project ",
                q(project.name),
                " and launching a fresh session..."
            ],
        ),
    }
}

/// The warning a pull request's clone owes when dux had to guess the branch
/// its new project leads with, or `None` when it did not guess.
fn leading_branch_guess_warning(
    done: &ClonedProject,
    project: &crate::model::Project,
) -> Option<StatusUpdate> {
    let (Some(guess), Some(pull_request)) =
        (&done.cloned.leading_branch_guess, &done.cloned.pull_request)
    else {
        return None;
    };
    let repository = format!(
        "{}/{}",
        pull_request.target.host, pull_request.target.owner_repo
    );
    let why = match &guess.remote_default {
        None => crate::status_text![
            "dux could not learn the default branch of ",
            n(repository),
            " from its remote, so project "
        ],
        Some(default) => crate::status_text![
            "dux learned that the default branch of ",
            n(repository),
            " is ",
            q(default),
            ", but the folder has no local branch of that name, so project "
        ],
    };
    let tail = if guess.checked_out {
        ", the branch the folder has checked out."
    } else {
        ", because the folder has no branch checked out."
    };
    Some(StatusUpdate::warning(crate::status_text![
        why,
        q(&project.name),
        " leads with ",
        q(&done.cloned.leading_branch),
        tail
    ]))
}

/// Test builds only: admits the folders a clone's job runs git in, the destination
/// and, for a pull request, the worktrees root its first agent's worktree is made under.
#[cfg(any(test, feature = "test-support"))]
fn admit_clone_folders(
    destination: &std::path::Path,
    paths: &crate::config::DuxPaths,
    offer: Option<&crate::pr_reference::PullRequestCloneOffer>,
) -> Vec<crate::test_scratch::BackgroundGit> {
    std::iter::once(destination)
        .chain(offer.map(|_| paths.worktrees_root.as_path()))
        .map(|folder| crate::test_scratch::admit_background_git(folder, "a clone job"))
        .collect()
}

impl Engine {
    /// Start a clone: answers the clone's keyed busy, or the sentence of the
    /// check that refused it, in which case nothing was started.
    pub(crate) fn begin_clone_project(
        &mut self,
        request: &CloneRequest,
        asked_by: CloneAskedBy,
    ) -> Result<StatusUpdate, StatusText> {
        let mode = if request.add_existing {
            CloneMode::AddExisting
        } else {
            CloneMode::Clone
        };
        if mode == CloneMode::AddExisting && request.pull_request.is_none() {
            return Err("add_existing needs a pull request.".into());
        }
        // A pull request's address is built here from the current policy and
        // protocols, never taken from the request; a typed address is expanded
        // with the same hosts and protocols the folder suggestion uses.
        let offer = match &request.pull_request {
            Some(target) => Some(self.clone_offer_for(target)?),
            None => None,
        };
        let request = &match &offer {
            Some(offer) => CloneRequest {
                url: offer.address.clone(),
                ..request.clone()
            },
            None => match crate::clone_project::expand_typed_address(
                &request.url,
                &self.clone_git_protocols(),
                &self.clone_github_hosts(),
            ) {
                Some(url) => CloneRequest {
                    url,
                    ..request.clone()
                },
                None => request.clone(),
            },
        };
        let projects: Vec<&str> = self.projects.iter().map(|p| p.path.as_str()).collect();
        let prepared =
            crate::clone_project::prepare_clone(request, home::home_dir().as_deref(), &projects)?;
        let destination = prepared.destination;
        // Before the engine records anything of the clone, so a refusal leaves none.
        #[cfg(any(test, feature = "test-support"))]
        let held = admit_clone_folders(&destination, &self.paths, offer.as_ref());
        let key = InFlightKey::Clone(destination.clone());
        if !self.mark_in_flight(key.clone()) {
            return Err(self.clone_destination_busy(&destination));
        }
        // One clone per repository at a time, held until the project exists, so
        // a plain clone and a pull request's into different folders cannot make
        // two projects.
        let repository_key = clone_repository_key(offer.as_ref(), &prepared.url);
        if let Some(repository) = &repository_key
            && !self.mark_in_flight(InFlightKey::CloneRepository(repository.clone()))
        {
            self.clear_in_flight(&key);
            return Err(self.clone_repository_busy(repository, offer.as_ref()));
        }
        if let Err(refused) = self.hold_path_for_in_flight(
            &key,
            &destination,
            crate::worktree_ops::WorktreeOpKind::CloneRepository,
        ) {
            self.clear_in_flight(&key);
            self.release_repository_key(repository_key.as_deref());
            return Err(refused.sentence("clone a repository there"));
        }
        let address = crate::clone_project::redact_remote_userinfo(&prepared.url);
        let busy = clone_busy_message(offer.as_ref(), mode, &address, &destination);
        let op = crate::engine::status_op(busy)
            .resolve_in_handler(|outcome: &CloneOutcome| outcome.final_status())
            .with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = self.begin_status_op(&op);
        self.clones.pending.insert(
            op_id.clone(),
            PendingClone {
                op,
                from_web: asked_by == CloneAskedBy::Browser,
                repository_key: repository_key.clone(),
                mode,
                destination: destination.clone(),
                review_copy: request.review_copy.consent(),
            },
        );
        let job = CloneJob {
            status_op_id: op_id.clone(),
            url: prepared.url,
            destination: destination.clone(),
            agent_name: prepared.agent_name.clone(),
            stall: Duration::from_secs(self.config.git.clone_stall_seconds.max(1)),
            processes: self.clones.processes.clone(),
            pull_request: offer.as_ref().map(|offer| PullRequestJob {
                target: offer.target(),
                projects: self.projects.clone(),
                policy: self.github_host_policy(),
                gh_program: self.gh_probe.program.clone(),
                review_copy: request.review_copy.consent(),
                worktrees_root: self.paths.worktrees_root.clone(),
            }),
            repository_key: repository_key.clone(),
            mode,
            git_env: self.clones.git_env.clone(),
        };
        self.spawn_clone_worker(
            job,
            prepared.agent_name,
            #[cfg(any(test, feature = "test-support"))]
            held,
        );
        Ok(pending)
    }

    /// The refusal when another clone or add already holds `destination`, saying
    /// what that holder is doing whatever this request would have done.
    fn clone_destination_busy(&self, destination: &std::path::Path) -> StatusText {
        if let Some(CloneMode::AddExisting) = self.clone_running_into(destination) {
            crate::status_text![
                "dux is already adding ",
                n(destination.display()),
                " as a project. Wait for it to finish, or pick another folder."
            ]
        } else {
            crate::status_text![
                "dux is already cloning a repository into ",
                n(destination.display()),
                " or setting one up there. Wait for it to finish, or pick another \
                 destination."
            ]
        }
    }

    /// The refusal when a clone or add of the same repository is already
    /// running, saying which it is and what the refused request does once it ends.
    fn clone_repository_busy(
        &self,
        repository: &str,
        offer: Option<&crate::pr_reference::PullRequestCloneOffer>,
    ) -> StatusText {
        let holder = self
            .clones
            .pending
            .values()
            .find(|held| held.repository_key.as_deref() == Some(repository))
            .map(|held| held.mode);
        let doing = if let Some(CloneMode::AddExisting) = holder {
            "dux is already adding a checkout of "
        } else {
            "dux is already cloning "
        };
        let next = if offer.is_some() {
            " for a new agent. Wait for it to finish, then use New agent from PR again."
        } else {
            " for a new agent. Wait for it to finish, then try the clone again."
        };
        crate::status_text![doing, n(repository), next]
    }

    /// The offer a pull request clone is built from, refused when GitHub
    /// integration is off or the target's host is not one `gh` is signed in to.
    fn clone_offer_for(
        &self,
        target: &PullRequestCloneTarget,
    ) -> Result<crate::pr_reference::PullRequestCloneOffer, StatusText> {
        if !self.pr_agent_command_available() {
            return Err(
                "GitHub PR agent creation requires GitHub integration and an authenticated gh CLI."
                    .into(),
            );
        }
        let reference = crate::pr_reference::TypedReference {
            host: Some(target.host.clone()),
            owner_repo: Some(target.owner_repo.clone()),
            number: Some(target.number),
        };
        crate::pr_reference::pull_request_clone_offer(
            &reference,
            &self.github_host_policy(),
            &self.github_git_protocols(),
        )
        .ok_or_else(|| {
            crate::status_text![
                "dux can't clone ",
                n(format!("{}/{}", target.host, target.owner_repo)),
                " because gh is not signed in to ",
                n(&target.host),
                ". Sign in with gh, then use New agent from PR again."
            ]
        })
    }

    /// Let go of the repository a pull request clone held. Releasing a key
    /// nobody holds does nothing, so every path that might own it calls this.
    fn release_repository_key(&mut self, key: Option<&str>) {
        if let Some(key) = key {
            self.clear_in_flight(&InFlightKey::CloneRepository(key.to_string()));
        }
    }

    /// Start the clone worker for `job`, whose in-flight key, hold and busy are
    /// already taken; the clone answers through `RepositoryCloned` however the
    /// worker ends or fails to start.
    fn spawn_clone_worker(
        &self,
        job: CloneJob,
        agent_name: String,
        #[cfg(any(test, feature = "test-support"))] in_test_folders: Vec<
            crate::test_scratch::BackgroundGit,
        >,
    ) {
        let worker_tx = self.worker_tx.clone();
        let op_id = job.status_op_id.clone();
        let destination = job.destination.clone();
        let repository_key = job.repository_key.clone();
        let mode = job.mode;
        let unstarted = (
            op_id.clone(),
            destination.clone(),
            agent_name.clone(),
            repository_key.clone(),
        );
        let spawned = super::spawn_worker::spawn_engine_thread("dux-clone", move || {
            #[cfg(any(test, feature = "test-support"))]
            let _in_test_folders = in_test_folders;
            // A panicking job still ends the key and the op, through the event below.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::clone_project::run_clone_job(job, &worker_tx);
            }))
            .is_err();
            if panicked {
                let said = clone_panicked_message(mode, &destination);
                let _ = worker_tx.send(crate::worker::WorkerEvent::RepositoryCloned {
                    status_op_id: Some(op_id),
                    path: destination,
                    agent_name,
                    repository_key,
                    mode,
                    result: Err(CloneOutcome::Failed(said)),
                });
            }
        });
        if let Err(err) = spawned {
            // The key, hold and busy are already taken, so the clone ends through
            // the failure the worker would have sent, which lands behind the
            // returned busy.
            crate::logger::error(&format!("Could not start the clone worker: {err}"));
            let (op_id, path, agent_name, repository_key) = unstarted;
            let _ = self
                .worker_tx
                .send(crate::worker::WorkerEvent::RepositoryCloned {
                    status_op_id: Some(op_id),
                    path,
                    agent_name,
                    repository_key,
                    mode,
                    result: Err(CloneOutcome::Failed(StatusText::from(format!(
                        "Could not start background worker: {err}. Nothing was added to \
                         the workspace."
                    )))),
                });
        }
    }

    /// What a clone or add that holds `path` is doing: its pending operation's
    /// mode, or a clone when the key is held and no operation names it.
    pub(crate) fn clone_running_into(&self, path: &std::path::Path) -> Option<CloneMode> {
        self.is_in_flight(&InFlightKey::Clone(path.to_path_buf()))
            .then(|| {
                self.clones
                    .pending
                    .values()
                    .find(|held| held.destination == path)
                    .map_or(CloneMode::Clone, |held| held.mode)
            })
    }

    /// The refusal for a request to set a repository up at `path` while a clone
    /// or an add holds it, worded by what the holder is doing.
    pub(crate) fn clone_running_refusal(
        &self,
        path: &std::path::Path,
    ) -> Option<crate::answer::Refused> {
        use crate::prose::Prose;
        let name = || Prose::new().name(path.display().to_string());
        Some(match self.clone_running_into(path)? {
            CloneMode::Clone => crate::answer::Refused::prose(
                Prose::new()
                    .text("dux is cloning a repository into ")
                    .then(name())
                    .text(". Please wait for it to finish."),
            ),
            CloneMode::AddExisting => crate::answer::Refused::prose(
                Prose::new()
                    .text("dux is adding ")
                    .then(name())
                    .text(" as a project for a pull request. Please wait for it to finish."),
            ),
        })
    }

    /// A clone's worker finished: free the destination, then end the operation
    /// if no project follows, or hand the ready clone to the surface that adds it.
    pub(crate) fn process_repository_cloned(
        &mut self,
        status_op_id: Option<String>,
        path: PathBuf,
        agent_name: String,
        repository_key: Option<String>,
        mode: CloneMode,
        result: Result<ClonedRepository, CloneOutcome>,
    ) -> EventReaction {
        self.clear_in_flight(&InFlightKey::Clone(path.clone()));
        match result {
            // The repository stays held until the project is registered.
            Ok(cloned) => EventReaction::AddProjectAfterClone(Box::new(ClonedProject {
                status_op_id,
                path,
                agent_name,
                cloned,
                repository_key,
                mode,
            })),
            Err(outcome) => {
                // No project follows this answer, so the repository is free.
                self.release_repository_key(repository_key.as_deref());
                if let Some(pending) = status_op_id
                    .as_ref()
                    .and_then(|id| self.clones.pending.remove(id))
                {
                    self.release_repository_key(pending.repository_key.as_deref());
                    pending.op.resolve(&outcome).into_reaction()
                } else {
                    let keyed = |update: StatusUpdate| match &status_op_id {
                        Some(id) => update.with_key(id.clone()),
                        None => update,
                    };
                    match outcome {
                        CloneOutcome::Refused(text) | CloneOutcome::Failed(text) => {
                            EventReaction::Status(keyed(StatusUpdate::error(text)))
                        }
                        CloneOutcome::Kept(text) => {
                            EventReaction::Status(keyed(StatusUpdate::warning(text).sticky()))
                        }
                        CloneOutcome::HandedOff => EventReaction::Nothing,
                    }
                }
            }
        }
    }

    /// Add a ready clone as a project and dispatch its agent create, ending the
    /// clone's operation: handed off to the create, whose final the user sees, or
    /// kept, saying what is done and what is missing. While a config reload
    /// runs, the clone waits for it and nothing ends yet.
    pub fn finish_clone(&mut self, done: &ClonedProject) -> EventReaction {
        if self.hold_clone_for_reload(done) {
            return EventReaction::Nothing;
        }
        self.add_cloned_project(done)
    }

    /// [`Self::finish_clone`] with no config reload in the way.
    fn add_cloned_project(&mut self, done: &ClonedProject) -> EventReaction {
        let Some((op_id, pending)) = done
            .status_op_id
            .as_ref()
            .and_then(|id| self.clones.pending.remove_entry(id))
        else {
            self.release_repository_key(done.repository_key.as_deref());
            // Nothing follows, so the clone's busy is retired here.
            return match &done.status_op_id {
                Some(id) => EventReaction::ClearStatus(id.clone()),
                None => EventReaction::Nothing,
            };
        };
        let address = &done.cloned.address;
        let path = done.path.to_string_lossy().into_owned();
        let display_name = crate::wire::display_project_name("", &path);
        let added = self.add_project_without_op(
            crate::wire::ProjectAdd {
                path: &path,
                display_name: display_name.clone(),
                current_branch: &done.cloned.branch,
                leading_branch: &done.cloned.leading_branch,
                status_message: crate::status_text![
                    "Added project ",
                    q(display_name),
                    " to the workspace."
                ],
                add_failed_prefix: "Couldn't add the project",
            },
            pending.op.scope().clone(),
            Some(&op_id),
        );
        // The project exists or never will: either way the repository is free.
        self.release_repository_key(done.repository_key.as_deref());
        self.release_repository_key(pending.repository_key.as_deref());
        let Some(project) = added
            .added
            .as_ref()
            .and_then(|(id, _)| self.projects.iter().find(|p| &p.id == id).cloned())
        else {
            let reason = added.failure(&"the add did not say why.".into());
            let kept = clone_not_added_message(done.mode, address, &path, &reason);
            return pending
                .op
                .resolve(&CloneOutcome::Kept(kept))
                .into_reaction();
        };
        // A config save still being written reports under a key of its own.
        let still_saving = added
            .statuses
            .into_iter()
            .filter(|status| {
                crate::statusline::StatusTone::from_wire(&status.tone)
                    == crate::statusline::StatusTone::Busy
            })
            .map(|status| EventReaction::Status(status.into_update()));
        let agent = &done.agent_name;
        let cloned = crate::clone_project::ClonedFor {
            address: address.clone(),
            path: done.path.clone(),
            project_name: project.name.clone(),
            project_id: project.id.clone(),
            agent_name: agent.clone(),
            mode: done.mode,
            pull_request: done
                .cloned
                .pull_request
                .as_ref()
                .map(|pull_request| pull_request.target.clone()),
        };
        let not_created =
            |reason: StatusText| CloneOutcome::Kept(cloned.agent_missing_named(None, reason));
        if done.cloned.name_taken {
            let kept = not_created(
                "a branch with that name already exists in the clone. Pick another name, or \
                 use New agent, which offers to attach to that branch."
                    .into(),
            );
            let mut reactions = vec![EventReaction::RebuildLeftItems];
            reactions.extend(still_saving);
            reactions.push(pending.op.resolve(&kept).into_reaction());
            return EventReaction::Multi(reactions);
        }
        let (request, busy_message) =
            clone_agent_request(done, &project, pending.review_copy.clone(), &cloned);
        // The create mints its busy from the engine's current origin, so it
        // reaches the connection that asked for the clone.
        let scope = pending.op.scope().clone();
        self.current_origin = scope.clone();
        self.last_created_op_id = None;
        let dispatched = self.apply(Command::DispatchCreateAgentRequest {
            request: Box::new(request),
            busy_message,
            term_size: (80, 24),
        });
        self.current_origin = crate::statusline::StatusScope::All;
        let created = self.last_created_op_id.take();
        let ending =
            self.end_clone_with_create(&op_id, pending, &project.id, created, dispatched, &cloned);
        let mut reactions = vec![EventReaction::RebuildLeftItems];
        reactions.extend(still_saving);
        reactions.push(ending);
        // Only after the project exists: a guess about a project that was not
        // added is no use to anyone.
        if let Some(warning) = leading_branch_guess_warning(done, &project) {
            reactions.push(EventReaction::Status(warning.with_scope(scope)));
        }
        EventReaction::Multi(reactions)
    }

    /// Hold a clone that would become a project while a config reload runs,
    /// the folder still held, and answer whether it was held. Its add would be
    /// put off behind the reload with nothing to say how it ends.
    fn hold_clone_for_reload(&mut self, done: &ClonedProject) -> bool {
        let held = self.reloading
            && done
                .status_op_id
                .as_ref()
                .is_some_and(|id| self.clones.pending.contains_key(id));
        if held {
            self.mark_in_flight(InFlightKey::Clone(done.path.clone()));
            self.clones.after_reload.push(done.clone());
        }
        held
    }

    /// Hand the clones a config reload held back to the surfaces again, as
    /// their workers did, so each follows on as a clone with no reload would.
    pub(crate) fn resume_clones_after_reload(&mut self) {
        for done in std::mem::take(&mut self.clones.after_reload) {
            let _ = self
                .worker_tx
                .send(crate::worker::WorkerEvent::RepositoryCloned {
                    status_op_id: done.status_op_id,
                    path: done.path,
                    agent_name: done.agent_name,
                    repository_key: done.repository_key,
                    mode: done.mode,
                    result: Ok(done.cloned),
                });
        }
    }

    /// End a clone's operation once its agent create was dispatched: handed
    /// off to the create, or kept, saying why the agent was not created.
    fn end_clone_with_create(
        &mut self,
        op_id: &str,
        pending: crate::clone_project::PendingClone,
        project_id: &str,
        created: Option<String>,
        dispatched: anyhow::Result<EventReaction>,
        cloned: &crate::clone_project::ClonedFor,
    ) -> EventReaction {
        let not_created =
            |reason: StatusText| CloneOutcome::Kept(cloned.agent_missing_named(None, reason));
        match (created, dispatched) {
            (Some(create), Ok(reaction)) => {
                // The record following the clone follows the create from here,
                // holding the new project the way a create's own record does.
                self.operations.hold(
                    op_id,
                    &crate::operations::Hold::shared(InFlightKey::Project(project_id.to_string())),
                );
                self.operations.hand_off(op_id, &create);
                EventReaction::Multi(vec![
                    pending.op.resolve(&CloneOutcome::HandedOff).into_reaction(),
                    reaction,
                ])
            }
            (_, Ok(reaction)) => {
                let reason = crate::wire::wire_statuses_from_reaction(&reaction)
                    .into_iter()
                    .find(|status| status.tone == "error")
                    .map_or_else(
                        || "the create did not start.".into(),
                        |status| StatusText::from_parts(status.message, status.segments),
                    );
                pending.op.resolve(&not_created(reason)).into_reaction()
            }
            (_, Err(error)) => pending
                .op
                .resolve(&not_created(format!("{error:#}").into()))
                .into_reaction(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CloneAskedBy;
    use crate::clone_project::{CloneRequest, UpfrontReviewCopy};
    use crate::engine::events::EventReaction;
    use crate::engine::test_support::test_engine;
    use crate::engine::{InFlightKey, StatusUpdate};
    use crate::statusline::StatusTone;

    fn statuses(reaction: EventReaction, into: &mut Vec<StatusUpdate>) {
        match reaction {
            EventReaction::Status(status) => into.push(status),
            EventReaction::Multi(reactions) => {
                for reaction in reactions {
                    statuses(reaction, into);
                }
            }
            _ => {}
        }
    }

    /// A typed address reaches the clone as the address it names: a short
    /// one as the address `gh` would use for that host, and a pasted page loses
    /// its page path on `github.com` and on a host the policy allows, and only
    /// there. With the GitHub integration off, whatever the probe last said,
    /// only `github.com` is GitHub's and a short form is cloned over https.
    #[test]
    fn a_typed_address_is_cloned_from_the_address_it_names() {
        let ghe_page = "https://ghe.corp.example/acme/widget/issues";
        for (integration, typed, expected) in [
            (
                true,
                "github.com/acme/widget",
                "git@github.com:acme/widget.git",
            ),
            (true, "acme/widget", "git@github.com:acme/widget.git"),
            (
                true,
                "https://github.com/acme/widget/issues",
                "https://github.com/acme/widget.git",
            ),
            (true, ghe_page, "https://ghe.corp.example/acme/widget.git"),
            (false, "acme/widget", "https://github.com/acme/widget.git"),
            (
                false,
                "https://github.com/acme/widget/issues",
                "https://github.com/acme/widget.git",
            ),
            (false, ghe_page, ghe_page),
        ] {
            let (mut engine, tmp) = test_engine();
            engine.github_integration_enabled = integration;
            engine.set_github_git_protocols(
                [("github.com".to_string(), crate::gh::GitProtocol::Ssh)].into(),
            );
            engine.set_github_host_policy(crate::gh::GithubHostPolicy::Hosts(
                ["ghe.corp.example".to_string()].into(),
            ));
            let destination = std::fs::canonicalize(tmp.path()).unwrap().join("dest");
            let request = CloneRequest {
                url: typed.to_string(),
                path: destination.to_string_lossy().into_owned(),
                agent_name: Some("first".to_string()),
                random_name: false,
                pull_request: None,
                add_existing: false,
                review_copy: UpfrontReviewCopy::default(),
            };
            crate::engine::fail_next_worker_spawn();
            let busy = engine
                .begin_clone_project(&request, CloneAskedBy::OtherSurface)
                .expect("the clone is dispatched");
            assert!(
                busy.message.contains(expected),
                "integration {integration}, {typed}: {busy:?}"
            );
        }
    }

    /// A clone whose worker thread cannot start ends its busy with the reason
    /// and frees the folder for another try, instead of panicking the engine.
    #[test]
    fn a_clone_whose_worker_cannot_start_ends_with_the_reason() {
        let (mut engine, tmp) = test_engine();
        let destination = std::fs::canonicalize(tmp.path()).unwrap().join("dest");
        let request = CloneRequest {
            url: tmp.path().join("remote").to_string_lossy().into_owned(),
            path: destination.to_string_lossy().into_owned(),
            agent_name: Some("first".to_string()),
            random_name: false,
            pull_request: None,
            add_existing: false,
            review_copy: UpfrontReviewCopy::default(),
        };
        crate::engine::fail_next_worker_spawn();
        let busy = engine
            .begin_clone_project(&request, CloneAskedBy::OtherSurface)
            .expect("the clone is dispatched");
        let mut applied = Vec::new();
        while let Ok(event) = engine.worker_rx.try_recv() {
            statuses(engine.process_worker_event(event), &mut applied);
        }
        let last = applied
            .iter()
            .rev()
            .find(|status| status.key == busy.key)
            .expect("the busy gets a final");
        assert_eq!(last.tone, StatusTone::Error, "{applied:?}");
        assert!(last.message.contains("injected test failure"), "{last:?}");
        assert!(engine.mark_in_flight(InFlightKey::Clone(destination)));
    }

    /// A clone runs git in its destination after the dispatch returns, so a
    /// destination in no scratch directory fails the test that starts the clone,
    /// before the engine marks anything in flight.
    #[test]
    fn a_clone_into_a_folder_no_scratch_directory_holds_fails_the_test_that_starts_it() {
        let (mut engine, tmp) = test_engine();
        let plain = tempfile::tempdir().unwrap();
        let destination = std::fs::canonicalize(plain.path()).unwrap().join("dest");
        let request = CloneRequest {
            url: tmp.path().join("remote").to_string_lossy().into_owned(),
            path: destination.to_string_lossy().into_owned(),
            agent_name: Some("first".to_string()),
            random_name: false,
            pull_request: None,
            add_existing: false,
            review_copy: UpfrontReviewCopy::default(),
        };
        // Without the admission the clone would run git; this ends it at the spawn.
        crate::engine::fail_next_worker_spawn();
        let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.begin_clone_project(&request, CloneAskedBy::OtherSurface)
        }));
        let payload = started.expect_err("the clone was dispatched");
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(
            message.starts_with("a clone job runs git in ")
                && message.contains(&destination.display().to_string()),
            "not the admission's panic: {message}"
        );
        assert!(engine.mark_in_flight(InFlightKey::Clone(destination)));
    }
}
