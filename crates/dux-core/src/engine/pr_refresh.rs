//! Refreshing one agent's pull request information when a person asks, instead
//! of waiting for the background check.
//!
//! The refresh is the agent's one-shot check with the debounce left out: it
//! holds the agent's [`InFlightKey::PrCheck`], so it never runs beside another
//! check of the same agent. Asked while a background check runs, it waits for
//! that check to end and then asks GitHub itself.

use std::time::Instant;

use chrono::Utc;

use super::{
    BackgroundSpawn, BackgroundWorkerSpec, Engine, EventReaction, Final, HandlerStatusOp,
    InFlightKey, StatusUpdate, status_op, unknown_session,
};
use crate::model::GhStatus;
use crate::status_text::StatusText;
use crate::worker::{PrRefreshFailure, PrStatusResult, WorkerEvent};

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
        PrRefreshEnd::Removed => Final::info(crate::status_text![
            "Stopped refreshing pull requests: agent ",
            q(agent),
            " was removed while dux asked GitHub."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::RateLimited { host }) => {
            cannot(crate::status_text![
                ": GitHub is rate-limiting requests to ",
                n(host),
                ". Wait for the limit to reset, then try again."
            ])
        }
        PrRefreshEnd::Failed(PrRefreshFailure::Unanswered { host }) => cannot(crate::status_text![
            ": gh got no answer from ",
            n(host),
            ". Check your network and that gh is signed in, then try again."
        ]),
        PrRefreshEnd::Failed(PrRefreshFailure::Stopped(reason)) => {
            cannot(crate::status_text![format!(
                ": the check stopped ({reason}). Try again."
            )])
        }
    }
}

impl Engine {
    /// Whether `session_id` has pull request features to refresh: every managed
    /// agent does, and a standalone agent only while a pull request is attached.
    pub fn pull_request_refresh_offered(&self, session_id: &str) -> bool {
        self.session_by_id(session_id).is_some_and(|session| {
            session.supports_branch_git()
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
    /// Refuses an unknown agent, one with nothing to refresh, one whose working
    /// copy is missing, and any agent while the GitHub integration is off or
    /// `gh` cannot be used.
    pub fn refresh_pull_requests(&mut self, session_id: &str) -> anyhow::Result<StatusUpdate> {
        let Some(session) = self.session_by_id(session_id) else {
            return Err(unknown_session(session_id));
        };
        let agent = session.display_label();
        if !self.pull_request_refresh_offered(session_id) {
            return Err(refusal(crate::status_text![
                q(agent),
                " is a standalone agent with no pull request attached, so there is nothing to \
                 refresh; attach one first."
            ]));
        }
        if let Some(reason) = self.github_refusal_for_refresh(&agent) {
            return Err(refusal(reason));
        }
        if self.working_copy_missing(session_id) {
            return Err(refusal(crate::status_text![
                "The working copy of ",
                q(agent),
                " is missing, so dux cannot tell which pull requests are its; recreate the \
                 working copy, then try again."
            ]));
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
                ". Turn it on (ui.github_integration), then try again."
            ]);
        }
        match self.gh_status {
            GhStatus::Available => None,
            GhStatus::Unknown => Some(crate::status_text![
                "dux is still checking whether gh works, so it cannot ",
                REFRESHING,
                q(agent),
                " yet; try again in a moment."
            ]),
            GhStatus::NotInstalled => Some(crate::status_text![
                "gh is not installed or not on PATH, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Install gh, re-check GitHub, then try again."
            ]),
            GhStatus::NotAuthenticated => Some(crate::status_text![
                "gh is not signed in to GitHub, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Run ",
                n("gh auth login"),
                ", re-check GitHub, then try again."
            ]),
            GhStatus::Unreachable => Some(crate::status_text![
                "gh could not be reached when dux last asked, so dux cannot ",
                REFRESHING,
                q(agent),
                ". Re-check GitHub once it works again, then try again."
            ]),
        }
    }

    /// Start the refresh asked for `session_id` if it is waiting and no other
    /// check of the agent is running.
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
            // Gone, or nothing left to ask about: the handler says which.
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
                    });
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

fn refusal(text: StatusText) -> anyhow::Error {
    crate::answer::Refused::status(text).into()
}
