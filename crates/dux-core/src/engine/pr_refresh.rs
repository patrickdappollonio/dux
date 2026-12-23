//! Refreshing one agent's pull request information when a person asks, instead
//! of waiting for the background check.
//!
//! The refresh is the agent's one-shot check with the debounce left out: it
//! holds the agent's [`InFlightKey::PrCheck`] while it asks, and waits for any
//! check that holds that key. The periodic poll and the startup refresh hold no
//! key, so one of them can run beside a refresh. Asked while a keyed background
//! check runs, it waits for that check to end and then asks GitHub itself.

use std::time::Instant;

use chrono::Utc;

use super::{
    BackgroundSpawn, BackgroundWorkerSpec, Engine, EventReaction, Final, HandlerStatusOp,
    InFlightKey, StatusUpdate, status_op, unknown_session,
};
use crate::model::{AgentPr, GhStatus, PrState};
use crate::status_text::StatusText;
use crate::worker::{PrRefreshFailure, PrStatusResult, PrSyncEntry, WorkerEvent};

/// A refresh a person asked for that has not ended yet.
#[derive(Debug)]
pub struct PendingPrRefresh {
    /// The busy it shows and the final that replaces it.
    op: HandlerStatusOp<PrRefreshOutcome>,
    /// The agent's name when it was asked, for the final.
    agent: String,
    /// Whether its check is running; `false` while it waits for a background
    /// check of the same agent to end.
    started: bool,
}

/// How a refresh ended, which its final says.
pub(super) struct PrRefreshOutcome {
    agent: String,
    ended: PrRefreshEnd,
}

enum PrRefreshEnd {
    /// GitHub answered and the agent's pull requests changed.
    Changed,
    /// GitHub answered and nothing the agent shows changed.
    Unchanged,
    /// The agent had nothing left to ask about when the check started.
    NothingLeft,
    /// The agent's working copy went missing while the refresh waited.
    WorkingCopyMissing,
    /// The worktree the person made stopped being one of its project's
    /// repository while the refresh waited.
    WorktreeOutOfReach,
    /// The agent was removed before the answer came back.
    Removed,
    /// GitHub's answer is missing.
    Failed(PrRefreshFailure),
}

const REFRESHING: &str = "refresh the pull request information for ";

fn pr_refresh_final(outcome: &PrRefreshOutcome) -> Final {
    let agent = outcome.agent.as_str();
    let cannot = |tail: StatusText| {
        Final::error(crate::status_text![
            "Could not ",
            REFRESHING,
            q(agent),
            tail
        ])
    };
    match &outcome.ended {
        PrRefreshEnd::Changed => Final::info(crate::status_text![
            "Refreshed the pull request information for ",
            q(agent),
            " from GitHub; the list now shows what GitHub has."
        ]),
        PrRefreshEnd::Unchanged => Final::info(crate::status_text![
            "Refreshed the pull request information for ",
            q(agent),
            " from GitHub; nothing changed since the last check."
        ]),
        PrRefreshEnd::NothingLeft => Final::info(crate::status_text![
            q(agent),
            " has no pull requests left to refresh."
        ]),
        PrRefreshEnd::WorkingCopyMissing => cannot(crate::status_text![
            ": its working copy is missing, so dux cannot tell which pull requests are its. \
             Recreate the working copy, then try again."
        ]),
        PrRefreshEnd::WorktreeOutOfReach => cannot(crate::status_text![
            ": its worktree is gone or is no longer a worktree of its project, so dux cannot \
             tell which pull requests are its. Bring the worktree back with git, then try again."
        ]),
        PrRefreshEnd::Removed => Final::info(crate::status_text![
            "Stopped refreshing pull requests: agent ",
            q(agent),
            " was removed while dux asked GitHub."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::RateLimited { host }) => {
            Final::warning(crate::status_text![
                "Could not ",
                REFRESHING,
                q(agent),
                ": GitHub is rate-limiting requests to ",
                n(host),
                ". Wait for the limit to reset, then try again."
            ])
        }
        PrRefreshEnd::Failed(PrRefreshFailure::Unanswered { host }) => cannot(crate::status_text![
            ": ",
            n("gh"),
            " got no answer from ",
            n(host),
            ". Check your network and that ",
            n("gh"),
            " is signed in, then try again."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::Stopped(reason)) => cannot(crate::status_text![
            ": the check stopped (",
            reason.clone(),
            "). Try again."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::NoAskableRemote) => cannot(crate::status_text![
            ": its working copy has no ",
            n("origin"),
            " on a GitHub host that dux can ask, so dux asked GitHub nothing. Point ",
            n("origin"),
            " at a repository on a host that ",
            n("gh"),
            " is signed in to, then try again."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::AllMerged) => Final::info(crate::status_text![
            "Every pull request of ",
            q(agent),
            " is merged and a merged pull request does not change, so dux asked GitHub nothing."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::HostNotAllowed { host }) => {
            cannot(crate::status_text![
                ": dux could not ask GitHub about its pull request on ",
                n(host),
                ", so dux asked GitHub nothing. If ",
                n("gh"),
                " has no account on that host, run ",
                n("gh auth login"),
                " for it; then re-check GitHub and try again."
            ])
        }
    }
}

impl Engine {
    /// Whether `session_id` has pull requests to refresh and nothing in the way:
    /// an agent that has some, or a managed agent whose GitHub repository a check
    /// has read, and no attach resolving for it.
    pub fn pull_request_refresh_offered(&self, session_id: &str) -> bool {
        !self.is_in_flight(&InFlightKey::PrAttach(session_id.to_string()))
            && self.session_by_id(session_id).is_some_and(|session| {
                (session.supports_branch_git() && self.pr_own_repos.contains_key(session_id))
                    || self
                        .agent_prs
                        .get(session_id)
                        .is_some_and(|rows| !rows.is_empty())
            })
    }

    /// Ask GitHub about one agent's pull requests now. Answers with the keyed
    /// busy whose final says how it ended, or, while a refresh of that agent is
    /// already running, with a sentence saying so.
    ///
    /// # Errors
    ///
    /// Refuses an unknown agent, one with a pull request attach resolving, one
    /// with nothing to refresh, one with no pull request whose worktree is
    /// missing or not its project's, and any agent
    /// while the GitHub integration is off or `gh` cannot be used.
    pub fn refresh_pull_requests(&mut self, session_id: &str) -> anyhow::Result<StatusUpdate> {
        let Some(session) = self.session_by_id(session_id) else {
            return Err(unknown_session(session_id));
        };
        let agent = session.display_label();
        if self.is_in_flight(&InFlightKey::PrAttach(session_id.to_string())) {
            return Err(super::pr_attach_in_flight(&agent));
        }
        if let Some(reason) = self.github_refusal_for_refresh(&agent) {
            return Err(refusal(reason));
        }
        if !self.pull_request_refresh_offered(session_id) {
            return Err(refusal(if session.supports_branch_git() {
                crate::status_text![
                    "dux has not found a GitHub repository for ",
                    q(agent),
                    ", so there is nothing to refresh. Point ",
                    n("origin"),
                    " at a repository on a host that ",
                    n("gh"),
                    " is signed in to, wait for the next check, then try again."
                ]
            } else {
                crate::status_text![
                    q(agent),
                    " is a standalone agent with no pull request attached, so there is \
                     nothing to refresh; attach one first."
                ]
            }));
        }
        // The pull requests an agent has are asked about by repository and number,
        // whatever its folder; only finding them by branch needs the worktree.
        let has_prs = self
            .agent_prs
            .get(session_id)
            .is_some_and(|rows| !rows.is_empty());
        if !has_prs && self.working_copy_missing(session_id) {
            return Err(refusal(crate::status_text![
                "The working copy of ",
                q(agent),
                " is missing, so dux cannot tell which pull requests are its; recreate the \
                 working copy, then try again."
            ]));
        }
        // Finding them by branch reads the folder, which dux does only while it is in reach.
        if !has_prs
            && self.worktree_replaced(session_id)
            && let Some(reason) = self.directory_out_of_reach_prose(session_id)
        {
            return Err(refusal(reason.into()));
        }
        if !has_prs && session.supports_branch_git() {
            // A worktree the person made is refused in its own words while it is
            // not a worktree of its project; a managed one always passes here.
            self.branch_git_workspace(
                session_id,
                "refresh the pull requests of",
                super::STANDALONE_ADD_AS_PROJECT_REMEDY,
            )?;
        }
        if self.pending_pr_refreshes.contains_key(session_id) {
            return Ok(StatusUpdate::info(crate::status_text![
                "dux is already refreshing the pull request information for ",
                q(agent),
                "; the result replaces the busy message when it lands."
            ]));
        }
        let op = status_op(crate::status_text![
            "Refreshing the pull request information for ",
            q(&agent),
            " from GitHub\u{2026}"
        ])
        .resolve_in_handler(pr_refresh_final)
        .with_scope(self.current_origin.clone());
        let pending = self.begin_status_op(&op);
        self.pending_pr_refreshes.insert(
            session_id.to_string(),
            PendingPrRefresh {
                op,
                agent,
                started: false,
            },
        );
        self.start_waiting_pr_refresh(session_id);
        Ok(pending)
    }

    /// Why GitHub cannot be asked right now, or `None` when it can.
    fn github_refusal_for_refresh(&self, agent: &str) -> Option<StatusText> {
        if !self.github_integration_enabled {
            return Some(crate::status_text![
                "The GitHub integration is turned off, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Turn on ",
                n("ui.github_integration"),
                ", then try again."
            ]);
        }
        match self.gh_status {
            GhStatus::Available => None,
            GhStatus::Unknown => Some(crate::status_text![
                "dux is still checking whether ",
                n("gh"),
                " works, so it cannot ",
                REFRESHING,
                q(agent),
                " yet; try again in a moment."
            ]),
            GhStatus::NotInstalled => Some(crate::status_text![
                n("gh"),
                " is not installed or not on PATH, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Install ",
                n("gh"),
                ", re-check GitHub, then try again."
            ]),
            GhStatus::NotAuthenticated => Some(crate::status_text![
                n("gh"),
                " is not signed in to GitHub, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Run ",
                n("gh auth login"),
                ", re-check GitHub, then try again."
            ]),
            GhStatus::Unreachable => Some(crate::status_text![
                n("gh"),
                " could not be reached when dux last asked, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Re-check GitHub once it works again, then try again."
            ]),
        }
    }

    /// Start the refresh asked for `session_id` if it is waiting and no check
    /// holding the agent's [`InFlightKey::PrCheck`] is running.
    pub(crate) fn start_waiting_pr_refresh(&mut self, session_id: &str) {
        let waiting = self
            .pending_pr_refreshes
            .get(session_id)
            .is_some_and(|pending| !pending.started);
        if !waiting || self.is_in_flight(&InFlightKey::PrCheck(session_id.to_string())) {
            return;
        }
        let minted = self.minted_branch_rename(session_id);
        let entry = self
            .session_by_id(session_id)
            .and_then(|session| self.pr_sync_entry(session, minted.as_deref()));
        let Some(entry) = entry else {
            // Gone, working copy missing, or nothing left to ask about: the
            // handler says which.
            self.send_pr_refresh_end(session_id, None);
            return;
        };
        if let Some(pending) = self.pending_pr_refreshes.get_mut(session_id) {
            pending.started = true;
        }
        self.pr_last_checked
            .insert(session_id.to_string(), Instant::now());
        let backoff = std::sync::Arc::clone(&self.pr_backoff);
        let policy = self.github_host_policy();
        let program = self.gh_probe.program.clone();
        let panic_sid = session_id.to_string();
        let job_sid = session_id.to_string();
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: format!("pr-refresh:{session_id}"),
                in_flight_key: Some(InFlightKey::PrCheck(session_id.to_string())),
                panic_event: Some(Box::new(move |reason| WorkerEvent::PullRequestsRefreshed {
                    session_id: panic_sid,
                    result: None,
                    failure: Some(PrRefreshFailure::Stopped(reason)),
                })),
            },
            move |tx| {
                let entry = super::confirmed_pr_entry(entry);
                // A person asked, so a host the poll is backing off from is
                // asked too: one call, whose answer still feeds the backoff.
                let (result, signals) = crate::gh::check_pr_for_entry(
                    &entry,
                    &crate::gh::BackoffSnapshot::default(),
                    &policy,
                    crate::gh::SyncTrigger::OneShot,
                    program.as_os_str(),
                );
                Self::apply_pr_backoff(&backoff, &signals, &tx);
                let failure = signals
                    .iter()
                    .find(|signal| signal.hard_failed)
                    .map(|signal| {
                        let host = signal.host.clone();
                        if signal.rate_limited {
                            PrRefreshFailure::RateLimited { host }
                        } else {
                            PrRefreshFailure::Unanswered { host }
                        }
                    })
                    // The backoff snapshot is empty, so no host is skipped for
                    // backoff; a call is signalled per host it reached, and no
                    // signal means the plan held no question.
                    .or_else(|| signals.is_empty().then(|| nothing_to_ask(&entry)));
                let _ = tx.send(WorkerEvent::PullRequestsRefreshed {
                    session_id: job_sid,
                    result: Some(result),
                    failure,
                });
            },
        );
        match spawned {
            BackgroundSpawn::Spawned => {}
            BackgroundSpawn::AlreadyInFlight => {
                // Another check took the slot first; wait for it instead.
                if let Some(pending) = self.pending_pr_refreshes.get_mut(session_id) {
                    pending.started = false;
                }
            }
            BackgroundSpawn::SpawnFailed => self.send_pr_refresh_end(
                session_id,
                Some(PrRefreshFailure::Stopped(
                    "dux could not start a background worker".to_string(),
                )),
            ),
        }
    }

    /// End a refresh that never reached GitHub through the same event a
    /// finished one sends, so one handler writes every final.
    fn send_pr_refresh_end(&self, session_id: &str, failure: Option<PrRefreshFailure>) {
        let _ = self.worker_tx.send(WorkerEvent::PullRequestsRefreshed {
            session_id: session_id.to_string(),
            result: None,
            failure,
        });
    }

    /// Apply what a refresh brought back and end its busy with the final that
    /// says how it went.
    pub(crate) fn process_pull_requests_refreshed(
        &mut self,
        session_id: &str,
        result: Option<PrStatusResult>,
        failure: Option<PrRefreshFailure>,
    ) -> EventReaction {
        let ran = result.is_some();
        let applied = if let Some(result) = result {
            self.apply_pr_status_result(result, Instant::now(), Utc::now())
        } else {
            if failure.is_some() {
                self.clear_in_flight(&InFlightKey::PrCheck(session_id.to_string()));
            }
            super::events::PrStatusApplied {
                current: self.session_by_id(session_id).is_some(),
                ..Default::default()
            }
        };
        self.retry_owed_branch_check(session_id);
        let settled = self.settle_pr_status(applied);
        let Some(pending) = self.pending_pr_refreshes.remove(session_id) else {
            return settled;
        };
        let ended = if !applied.current {
            PrRefreshEnd::Removed
        } else if let Some(failure) = failure {
            PrRefreshEnd::Failed(failure)
        } else if !ran && self.working_copy_missing(session_id) {
            PrRefreshEnd::WorkingCopyMissing
        } else if !ran && self.worktree_out_of_reach(session_id) {
            PrRefreshEnd::WorktreeOutOfReach
        } else if !ran {
            PrRefreshEnd::NothingLeft
        } else if applied.changed {
            PrRefreshEnd::Changed
        } else {
            PrRefreshEnd::Unchanged
        };
        let status = pending.op.resolve(&PrRefreshOutcome {
            agent: pending.agent,
            ended,
        });
        EventReaction::Multi(vec![settled, status.into_reaction()])
    }
}

/// Why a check for `entry` planned no question. A managed agent always asks
/// about its branch in an askable repository, so it has none; an agent with
/// only attached pull requests asks about each that is not final, on a host
/// `gh` serves.
fn nothing_to_ask(entry: &PrSyncEntry) -> PrRefreshFailure {
    if entry.discovery.is_some() {
        return PrRefreshFailure::NoAskableRemote;
    }
    let settled = |row: &AgentPr| row.state == PrState::Merged && row.last_refreshed_at.is_some();
    match entry.known.iter().find(|row| !settled(row)) {
        None => PrRefreshFailure::AllMerged,
        Some(row) => PrRefreshFailure::HostNotAllowed {
            host: row.host.clone(),
        },
    }
}

fn refusal(text: StatusText) -> anyhow::Error {
    crate::answer::Refused::status(text).into()
}
