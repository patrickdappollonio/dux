//! `Engine::retry_resume_fallback`, the engine-owned resume-fallback retry.
//! Both retry paths call it so removal and re-dispatch happen atomically, with
//! no moment where a session has neither its old nor its new provider.

use std::time::Duration;

use crate::engine::events::EventReaction;
use crate::engine::{Command, Engine, InFlightKey};
use crate::ids::{TabId, TabIdRef};
use crate::model::{AgentSession, ProviderKind, SessionStatus};
use crate::worker::{AgentLaunchKind, AgentLaunchRequest};

/// What the sweep should do with one resume candidate, decided purely from its
/// observable state so both detection windows live in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResumeFallbackDecision {
    /// The provider exited leaving no readable text: relaunch fresh (window a).
    RetryExitedSilent,
    /// The provider exited having left readable text: drop the candidate and
    /// let the exit-prune path keep the dormant tab (window a).
    DropSpokenExit,
    /// Still running with no visible output past `resume_wait_timeout_ms`:
    /// relaunch fresh.
    RetryHungTimeout,
    /// Healthy (or not yet decidable): leave the candidate alone.
    Wait,
}

/// Decides the sweep's action from the provider's observable flags; a `None` or
/// `0` timeout disables the hung check.
pub(crate) fn resume_fallback_decision(
    screen: ResumedScreen,
    timeout_ms: Option<u64>,
    elapsed: Duration,
) -> ResumeFallbackDecision {
    let ResumedScreen {
        exited,
        readable,
        has_output,
    } = screen;
    if exited {
        return if readable {
            ResumeFallbackDecision::DropSpokenExit
        } else {
            ResumeFallbackDecision::RetryExitedSilent
        };
    }
    match timeout_ms {
        Some(ms) if ms > 0 && elapsed >= Duration::from_millis(ms) && !has_output => {
            ResumeFallbackDecision::RetryHungTimeout
        }
        _ => ResumeFallbackDecision::Wait,
    }
}

/// What a resumed provider's pane shows, as [`resume_fallback_decision`]
/// reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResumedScreen {
    /// The provider has exited.
    pub(crate) exited: bool,
    /// The screen holds a printable, non-whitespace character.
    pub(crate) readable: bool,
    /// The provider has written any output at all.
    pub(crate) has_output: bool,
}

/// Outcome of an attempted resume-fallback retry; the caller must react
/// differently to each.
#[derive(Debug)]
pub enum ResumeFallbackOutcome {
    /// Engine removed the candidate, provider and pin and dispatched a fresh
    /// `resume:false` launch. Treat the session as handled: skip the normal exit
    /// and Detached cleanup and the post-exit UI and PR follow-ups.
    Retried {
        /// The relaunch to apply.
        reaction: Box<EventReaction>,
    },
    /// A launch is already in flight for this session, so the engine touched nothing.
    /// Treat the session as protected and skip the exit cleanup, as if retried.
    InFlight,
    /// The session is no longer a candidate and any stale entry is gone; the
    /// caller falls through to normal exit handling.
    NotCandidate,
}

impl Engine {
    /// Record that a tab's run just started as a resume, in both the candidate
    /// map the sweep watches and the run fact the exit path reads.
    pub(crate) fn note_resume_launch(&mut self, tab_id: &TabId) {
        self.resume_fallback_candidates
            .insert(tab_id.clone(), std::time::Instant::now());
        self.resumed_tab_runs.insert(tab_id.clone());
    }

    /// Build an `AgentLaunchRequest` from engine state; `pty_size` is the only
    /// front-end input, and every surface delegates here.
    pub fn build_agent_launch_request(
        &self,
        session: AgentSession,
        start: crate::model::ConversationStart,
        pty_size: (u16, u16),
        kind: AgentLaunchKind,
    ) -> AgentLaunchRequest {
        let tab_id = session.slot_tab_id().to_owned();
        self.build_tab_launch_request(tab_id, None, session, start, pty_size, kind)
    }

    /// Tab-aware launch-request builder: `None` uses the session's own provider,
    /// `Some` an extra tab's; only a tab with no live or launching sibling resumes.
    pub(crate) fn build_tab_launch_request(
        &self,
        tab_id: TabId,
        tab_provider: Option<ProviderKind>,
        session: AgentSession,
        start: crate::model::ConversationStart,
        pty_size: (u16, u16),
        kind: AgentLaunchKind,
    ) -> AgentLaunchRequest {
        let requested_provider = tab_provider.unwrap_or_else(|| session.provider.clone());
        let resolved = crate::config::resolve_provider(&self.config, &requested_provider);
        let provider = resolved.provider;
        let plan = self.launch_plan(
            &session,
            &tab_id,
            &provider,
            start,
            crate::engine::ResumeStart::Eligible,
        );
        let resume = plan.start.is_resume();
        let provider_config = resolved.config;
        // A standalone agent has no project to overlay, so it gets the global environment.
        let env = self.session_env(&session);
        AgentLaunchRequest {
            session,
            tab_id,
            provider,
            replaced_missing_provider: resolved.replaced,
            agent_environment: crate::agent_environment::AgentEnvironment::new(
                &self.config.agent_environment,
                &provider_config,
            ),
            provider_config,
            env,
            identity: self.resolved_identity(),
            resume,
            plan,
            pty_size,
            scrollback_lines: self.config.ui.agent_scrollback_lines,
            kind,
            // Landing is minimized by default; a fullscreen-seeking gesture flips it.
            wants_fullscreen: false,
            // Loud by default; a caller that quiets its completion says so on the request.
            status_quiet: crate::statusline::QuietSurfaces::LOUD,
        }
    }

    /// Build the launch request for reopening a dormant extra tab, or `None` for
    /// an unknown tab or a gone session; only a sole live or launching tab resumes.
    pub fn dormant_tab_launch_request(
        &self,
        tab_id: &str,
        pty_size: (u16, u16),
    ) -> Option<AgentLaunchRequest> {
        // Transport-facing: the web relaunches a dormant tab by id.
        let tab_id = TabIdRef::new(tab_id);
        let provider = self.agent_tabs.get(tab_id)?.provider.clone();
        self.dormant_tab_launch_request_as(tab_id, &provider, pty_size)
    }

    /// [`Engine::dormant_tab_launch_request`] launching `provider` rather than
    /// the tab's own: a restarted tab keeps the provider its process was running.
    pub(crate) fn dormant_tab_launch_request_as(
        &self,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        pty_size: (u16, u16),
    ) -> Option<AgentLaunchRequest> {
        let tab = self.agent_tabs.get(tab_id)?;
        let session = self
            .sessions
            .iter()
            .find(|s| s.id == tab.session_id)?
            .clone();
        let resolved = crate::config::resolve_provider(&self.config, provider);
        let resume = self.tab_resume_decision(
            &session,
            tab_id,
            &resolved.provider,
            crate::model::ConversationStart::Resume,
            crate::engine::ResumeStart::Eligible,
        );
        let status_message = if resume.is_tracked() && resume.is_resume() {
            format!(
                "Reopened this tab's {} conversation.",
                resolved.provider.as_str()
            )
        } else if resume.is_tracked() {
            format!(
                "Started a new {} conversation in this tab.",
                resolved.provider.as_str()
            )
        } else if resume.is_resume() {
            format!(
                "Resumed the {} conversation in this tab.",
                resolved.provider.as_str()
            )
        } else {
            format!(
                "Started a fresh {} conversation in this tab.",
                resolved.provider.as_str()
            )
        };
        let mut status_message = crate::status_text::StatusText::from(status_message);
        if let Some(note) = self.shared_folder_fresh_note(
            &session,
            tab_id,
            &resolved.provider,
            crate::model::ConversationStart::Resume,
            crate::engine::ResumeStart::Eligible,
        ) {
            status_message.push(note);
        }
        // A resumed tab already paints the prior conversation, so its status stays quiet.
        Some(
            self.build_tab_launch_request(
                tab_id.to_owned(),
                Some(provider.clone()),
                session,
                crate::model::ConversationStart::Resume,
                pty_size,
                AgentLaunchKind::Tab {
                    is_fresh: false,
                    status_message,
                },
            )
            .quiet_status_on(if resume.is_resume() {
                crate::statusline::QuietSurfaces::BOTH
            } else {
                crate::statusline::QuietSurfaces::LOUD
            }),
        )
    }

    /// The provider a resume fallback starts fresh in `tab_id`: the agent's own
    /// for its slot tab, and for an extra tab the one it continues.
    fn fresh_relaunch_provider(&self, session: &AgentSession, tab_id: &TabIdRef) -> ProviderKind {
        let requested = if self.is_slot_tab(session, tab_id) {
            session.provider.clone()
        } else {
            self.tab_relaunch_provider(session, tab_id)
        };
        crate::config::resolve_provider(&self.config, &requested).provider
    }

    /// Attempt a resume-fallback retry for `session_id`; every state transition
    /// happens inside this one call, so no tick sees a half-applied state.
    pub(crate) fn retry_resume_fallback(
        &mut self,
        tab_id: &str,
        pty_size: (u16, u16),
        status_message: crate::status_text::StatusText,
    ) -> ResumeFallbackOutcome {
        // Transport-facing entry point: named here, at the door.
        let tab_id = TabIdRef::new(tab_id);
        // 1. A launch already in flight for THIS tab: protect it, touch nothing.
        if self.is_in_flight(&InFlightKey::AgentLaunch(tab_id.to_owned())) {
            return ResumeFallbackOutcome::InFlight;
        }
        // 2. Not (any longer) a candidate: nothing to retry.
        if !self.resume_fallback_candidates.contains_key(tab_id) {
            return ResumeFallbackOutcome::NotCandidate;
        }
        // 3. Owning session gone: drop the stale candidate and fall through.
        let Some(session_id) = self.owning_session_for_tab(tab_id.as_str()) else {
            self.resume_fallback_candidates.remove(tab_id);
            return ResumeFallbackOutcome::NotCandidate;
        };
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id).cloned() else {
            self.resume_fallback_candidates.remove(tab_id);
            return ResumeFallbackOutcome::NotCandidate;
        };
        // Capture the provider to start fresh BEFORE tearing down the pin and
        // the launch record it is read from.
        let is_session_slot = self.is_slot_tab(&session, tab_id);
        let provider = self.fresh_relaunch_provider(&session, tab_id);
        // 4. Tear down the stale resume attempt through the one teardown that
        //    knows every tab-keyed map.
        self.clear_tab_runtime(tab_id);
        // 5. Build a fresh, non-resume launch request, tab-scoped for an extra tab.
        let request = if is_session_slot {
            self.build_agent_launch_request(
                session,
                crate::model::ConversationStart::Fresh,
                pty_size,
                AgentLaunchKind::ResumeFallback { status_message },
            )
        } else {
            self.build_tab_launch_request(
                tab_id.to_owned(),
                Some(provider),
                session,
                crate::model::ConversationStart::Fresh,
                pty_size,
                AgentLaunchKind::Tab {
                    is_fresh: false,
                    status_message,
                },
            )
        };
        // 6. Dispatch; the pre-check above means only a failed thread spawn can
        //    still answer without launching.
        let reaction = match self.apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        }) {
            Ok(r) => r,
            Err(e) => EventReaction::Status(crate::engine::StatusUpdate::error(format!("{e:#}"))),
        };
        let launched = matches!(
            &reaction,
            EventReaction::DispatchAgentLaunchView(view) if view.launched
        );
        if !launched
            && is_session_slot
            && self.mark_session_status(&session_id, SessionStatus::Detached)
        {
            self.update_pr_sync_sessions();
        }
        self.note_restart_resume_fell_back(
            tab_id,
            if launched {
                crate::engine::lifecycle::FreshLaunch::Started
            } else {
                crate::engine::lifecycle::FreshLaunch::Failed
            },
        );
        ResumeFallbackOutcome::Retried {
            reaction: Box::new(reaction),
        }
    }

    /// Sweep every resume-fallback candidate through both detection windows and act
    /// on each; must run before `prune_exited_ptys`, which would reap a retried provider.
    pub fn sweep_resume_fallbacks(&mut self, pty_size: (u16, u16)) -> Vec<EventReaction> {
        let mut reactions = Vec::new();
        // Snapshot the candidate ids: `retry_resume_fallback` mutates the map.
        let candidates: Vec<TabId> = self.resume_fallback_candidates.keys().cloned().collect();
        for tab_id in candidates {
            let Some(&started_at) = self.resume_fallback_candidates.get(&tab_id) else {
                continue;
            };
            let Some(session_id) = self.owning_session_for_tab(tab_id.as_str()) else {
                // Stale candidate with no owning session: drop it.
                self.resume_fallback_candidates.remove(&tab_id);
                continue;
            };
            let Some(session) = self.sessions.iter().find(|s| s.id == session_id).cloned() else {
                self.resume_fallback_candidates.remove(&tab_id);
                continue;
            };
            let provider = self.tab_running_provider(&session, &tab_id);
            let fresh_provider = self.fresh_relaunch_provider(&session, &tab_id);
            let Some(client) = self.providers.get(&tab_id) else {
                // A candidate with no live provider is stale (already torn down).
                self.resume_fallback_candidates.remove(&tab_id);
                continue;
            };
            let timeout_ms = self
                .tab_provider_config(&tab_id, &provider)
                .resume_wait_timeout_ms;
            let decision = resume_fallback_decision(
                ResumedScreen {
                    exited: client.is_exited(),
                    readable: client.has_readable_output(),
                    has_output: client.has_output(),
                },
                timeout_ms,
                started_at.elapsed(),
            );
            let location = self.session_location_phrase(&session);
            let status_message = match decision {
                ResumeFallbackDecision::RetryExitedSilent => crate::status_text![
                    "No prior session to resume for agent ",
                    q(session.display_label()),
                    ". Started a fresh ",
                    n(fresh_provider.as_str()),
                    " session in ",
                    location,
                    "."
                ],
                ResumeFallbackDecision::RetryHungTimeout => crate::status_text![
                    "Resume timed out for agent ",
                    q(session.display_label()),
                    " with no visible output. Started a fresh ",
                    n(fresh_provider.as_str()),
                    " session in ",
                    location,
                    "."
                ],
                ResumeFallbackDecision::DropSpokenExit => {
                    self.resume_fallback_candidates.remove(&tab_id);
                    continue;
                }
                ResumeFallbackDecision::Wait => continue,
            };
            crate::logger::info(&format!(
                "resume fallback for agent \"{}\": {}",
                session.display_label(),
                match decision {
                    ResumeFallbackDecision::RetryExitedSilent =>
                        "resume exited without saying anything, retrying fresh",
                    _ => "resume produced no visible output within timeout, retrying fresh",
                }
            ));
            if let ResumeFallbackOutcome::Retried { reaction } =
                self.retry_resume_fallback(tab_id.as_str(), pty_size, status_message)
            {
                reactions.push(*reaction);
            }
        }
        reactions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{sample_session, test_engine};
    use std::time::Instant;

    /// The dormant-tab relaunch request is built in one core place so the
    /// fresh-launch wording cannot drift between the TUI and the web. The request
    /// carries the message inside its `AgentLaunchKind::Tab`.
    #[test]
    fn dormant_tab_launch_request_builds_a_fresh_tab_launch_with_one_message() {
        use crate::engine::test_support::sample_tab;
        use crate::worker::AgentLaunchKind;

        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat/x"));
        // An extra, dormant tab (a row but no live provider).
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));

        let request = engine
            .dormant_tab_launch_request("tab-2", (24, 80))
            .expect("a dormant extra tab yields a launch request");
        assert_eq!(request.tab_id.as_str(), "tab-2");
        assert_eq!(request.provider.as_str(), "codex");
        // No live sibling of this provider, so the tab is eligible to resume.
        match request.kind {
            AgentLaunchKind::Tab {
                is_fresh,
                status_message,
            } => {
                assert!(!is_fresh, "dormant relaunch is never the create-fresh kind");
                // The default test config's codex has no resume flag, so it starts fresh.
                assert_eq!(
                    status_message,
                    "Started a fresh codex conversation in this tab."
                );
            }
            other => panic!("expected a Tab launch, got {other:?}"),
        }
        // An empty transcript looks like a failure, so the fresh line is owed.
        assert_eq!(request.status_quiet, crate::statusline::QuietSurfaces::LOUD);
    }

    /// A tab that resumes paints its prior conversation, which is the big and
    /// unmistakable change, so "Resumed the ... conversation" goes unsaid.
    #[test]
    fn a_resuming_dormant_tab_relaunch_is_quiet_on_both_surfaces() {
        use crate::engine::test_support::sample_tab;
        use crate::worker::AgentLaunchKind;

        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat/x");
        session.started_providers = vec!["codex".into()];
        engine.sessions.push(session);
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        // Make codex resume-capable in this config; the default test provider
        // has no resume flag, so the fresh half of the rule would answer instead.
        engine
            .config
            .providers
            .commands
            .get_mut("codex")
            .expect("a codex provider block")
            .resume_args = Some(vec!["--continue".to_string()]);

        let request = engine
            .dormant_tab_launch_request("tab-2", (24, 80))
            .expect("a dormant extra tab yields a launch request");
        assert!(
            request.resume,
            "no live sibling owns the codex conversation"
        );
        match &request.kind {
            AgentLaunchKind::Tab { status_message, .. } => {
                assert_eq!(
                    status_message,
                    "Resumed the codex conversation in this tab."
                );
            }
            other => panic!("expected a Tab launch, got {other:?}"),
        }
        assert_eq!(request.status_quiet, crate::statusline::QuietSurfaces::BOTH);
    }

    #[test]
    fn dormant_tab_launch_request_is_none_for_an_unknown_tab() {
        let (engine, _tmp) = test_engine();
        assert!(
            engine
                .dormant_tab_launch_request("nope", (24, 80))
                .is_none()
        );
    }

    // The pure resume-fallback DECISION (both detection windows), owned by core
    // so `dux serve` gets the same continue-then-fresh behavior the TUI has.
    use super::{ResumeFallbackDecision as D, resume_fallback_decision};
    use std::time::Duration;

    #[test]
    fn resume_that_exited_saying_nothing_relaunches_fresh() {
        // Window (a): the resume exited at once leaving no readable text.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: true,
                    readable: false,
                    has_output: false
                },
                Some(3000),
                Duration::from_secs(1)
            ),
            D::RetryExitedSilent,
        );
    }

    #[test]
    fn resume_that_exited_having_said_something_is_dropped_not_retried() {
        // Readable text means the provider spoke, so the ending is kept.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: true,
                    readable: true,
                    has_output: true
                },
                Some(3000),
                Duration::from_secs(1)
            ),
            D::DropSpokenExit,
        );
    }

    #[test]
    fn resume_that_hangs_past_the_timeout_with_no_output_relaunches_fresh() {
        // Window (b): still running past the timeout with no visible output.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: false,
                    readable: false,
                    has_output: false
                },
                Some(2000),
                Duration::from_millis(2500)
            ),
            D::RetryHungTimeout,
        );
    }

    /// End to end: a resume candidate whose provider exited without leaving a
    /// readable character behind is retried fresh by the sweep (candidate +
    /// provider gone, a launch now in flight), so `dux serve` (which calls the
    /// same sweep) recovers instead of showing "Agent exited".
    #[test]
    fn sweep_retries_a_silent_exited_resume_candidate() {
        use crate::pty::PtyClient;
        use std::path::Path;
        use std::time::Instant;

        let (mut engine, tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        // A provider that exits having said nothing readable at all.
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "printf '\\033[2J'".to_string()],
            Path::new("."),
            10,
            40,
            100,
        )
        .expect("spawn");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("s1-slot"), Instant::now());

        // Wait for the child to exit so the sweep sees `is_exited`.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !engine
            .providers
            .get(TabIdRef::new("s1-slot"))
            .is_some_and(crate::pty::PtyClient::is_exited)
        {
            assert!(Instant::now() < deadline, "child never exited");
            std::thread::sleep(Duration::from_millis(20));
        }

        let reactions = engine.sweep_resume_fallbacks((24, 80));
        assert_eq!(reactions.len(), 1, "one retry reaction");
        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("s1-slot")),
            "the retried candidate is cleared"
        );
        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the retry removed the exited provider"
        );
        assert!(
            engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1-slot"))),
            "a fresh launch is now in flight"
        );
    }

    /// A resumed provider that exited after printing `rows` lines.
    fn engine_with_an_exited_resume(rows: &[&str]) -> (Engine, crate::test_scratch::ScratchDir) {
        engine_with_an_exited_resume_printing(&(rows.join("\\n") + "\\n"))
    }

    /// A resumed provider that exited after `printf`-ing `payload` (a shell
    /// single-quoted `printf` format, so escapes are written as they would be in
    /// the script), in an engine whose provider command cannot be spawned, so a
    /// fresh relaunch fails at once instead of starting a real CLI on this
    /// machine. Returns once the child has exited, which is the state the
    /// maintenance order below expects.
    fn engine_with_an_exited_resume_printing(
        payload: &str,
    ) -> (Engine, crate::test_scratch::ScratchDir) {
        use crate::pty::PtyClient;
        use std::time::Instant;

        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "claude".to_string(),
            crate::config::ProviderCommandConfig {
                command: "dux-test-no-such-provider-binary".to_string(),
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        engine.sessions.push(session);

        let script = format!("printf '{payload}'; exit 1");
        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), script],
            tmp.path(),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine.note_resume_launch(&TabId::new("s1-slot"));

        let deadline = Instant::now() + Duration::from_secs(5);
        while !engine
            .providers
            .get(TabIdRef::new("s1-slot"))
            .is_some_and(crate::pty::PtyClient::is_exited)
        {
            assert!(Instant::now() < deadline, "child never exited");
            std::thread::sleep(Duration::from_millis(20));
        }
        (engine, tmp)
    }

    /// The maintenance order, sweep then prune: readable text leaves the
    /// candidate alone, and the prune carries the provider's words to the warning.
    #[test]
    fn a_two_line_refusal_survives_the_sweep_and_reaches_the_warning() {
        use std::time::Instant;

        let (mut engine, _tmp) = engine_with_an_exited_resume(&[
            "Your most recent conversation is running in the background.",
            "Use `agents` to attach to it.",
        ]);

        let reactions = engine.sweep_resume_fallbacks((24, 80));
        assert!(
            reactions.is_empty(),
            "a resume that printed real output is dropped by the sweep, never retried"
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break pruned;
            }
            assert!(Instant::now() < deadline, "the provider was never pruned");
            std::thread::sleep(Duration::from_millis(20));
        };
        let agent = pruned
            .iter()
            .find(|p| p.id == "s1-slot")
            .expect("the slot tab pruned");
        let excerpt = agent
            .refused_resume_excerpt
            .as_ref()
            .expect("a refusal with words in it reaches the exit path");
        let warning = crate::tab_verdict::refused_resume_warning(
            &agent.label,
            excerpt,
            "Open the agent to see the full output, or start a fresh session.",
        )
        .expect("there are words to quote");
        assert!(
            warning.contains("could not resume its previous session"),
            "got {warning:?}"
        );
        assert!(
            warning.contains("Use `agents` to attach to it."),
            "the provider's own remedy must survive the whole path, got {warning:?}"
        );
    }

    /// The same order for a resume that left nothing readable behind: only
    /// escape sequences and blanks, so the sweep starts a fresh session and the
    /// exit never reaches the prune.
    #[test]
    fn a_silent_refusal_is_taken_as_nothing_to_resume_and_starts_fresh() {
        // Alternate screen on, clear, home, a couple of blank rows, cursor
        // hidden: bytes on the wire, not one character a person could read.
        let (mut engine, _tmp) = engine_with_an_exited_resume_printing(
            "\\033[?1049h\\033[2J\\033[H   \\n \\n\\033[?25l",
        );

        let reactions = engine.sweep_resume_fallbacks((24, 80));
        assert_eq!(reactions.len(), 1, "the sweep retried the resume fresh");
        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the retry pulled the exited provider before the prune could see it"
        );
        assert!(
            engine
                .prune_exited_ptys()
                .iter()
                .all(|pruned| pruned.id != "s1-slot"),
            "there is nothing left for the prune to report, warning included"
        );

        // The relaunch cannot start (the command does not exist), so the worker
        // channel carries the request with the message it would have shown.
        let event = engine
            .worker_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the fresh relaunch reports back");
        let kind = match event {
            crate::worker::WorkerEvent::AgentLaunchFailed(data) => data.request.kind,
            crate::worker::WorkerEvent::AgentLaunchReady(data) => data.request.kind,
            _ => panic!("expected a launch outcome from the fresh relaunch"),
        };
        let AgentLaunchKind::ResumeFallback { status_message } = kind else {
            panic!("the relaunch is a resume fallback");
        };
        assert!(
            status_message.starts_with("No prior session to resume for agent"),
            "the fresh-start message is unchanged, got {status_message:?}"
        );
        assert!(
            status_message.contains("Started a fresh claude session in"),
            "and it says what it started and where, got {status_message:?}"
        );
    }

    /// A healthy resume candidate (still running, within its timeout window) is
    /// left alone by the sweep.
    #[test]
    fn sweep_leaves_a_healthy_resume_candidate_alone() {
        use crate::pty::PtyClient;
        use std::path::Path;
        use std::time::Instant;

        let (mut engine, tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        // A long-lived provider (cat blocks on stdin, stays running, no output).
        let client = PtyClient::spawn("cat", &[], Path::new("."), 10, 40, 100).expect("spawn");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("s1-slot"), Instant::now());

        let reactions = engine.sweep_resume_fallbacks((24, 80));
        assert!(reactions.is_empty(), "no retry for a healthy resume");
        assert!(
            engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("s1-slot")),
            "the candidate is kept for a later tick"
        );
        assert!(
            engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the provider stays live"
        );
    }

    #[test]
    fn a_healthy_resume_waits() {
        // Still running, within the timeout: leave it alone.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: false,
                    readable: false,
                    has_output: false
                },
                Some(3000),
                Duration::from_millis(500)
            ),
            D::Wait,
        );
        // Still running, past the timeout but it HAS produced output: healthy.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: false,
                    readable: true,
                    has_output: true
                },
                Some(2000),
                Duration::from_secs(5)
            ),
            D::Wait,
        );
        // Still running, no timeout configured: never treated as hung.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: false,
                    readable: false,
                    has_output: false
                },
                None,
                Duration::from_secs(60)
            ),
            D::Wait,
        );
        // Still running, timeout of 0 disables the hung window.
        assert_eq!(
            resume_fallback_decision(
                ResumedScreen {
                    exited: false,
                    readable: false,
                    has_output: false
                },
                Some(0),
                Duration::from_secs(60)
            ),
            D::Wait,
        );
    }

    #[test]
    fn retry_returns_in_flight_and_touches_nothing_when_launch_pending() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("s1-slot"), Instant::now());
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));

        let outcome = engine.retry_resume_fallback("s1-slot", (24, 80), "msg".to_string().into());

        assert!(matches!(outcome, ResumeFallbackOutcome::InFlight));
        assert!(
            engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1-slot"))));
    }

    #[test]
    fn retry_dispatches_and_clears_state_on_happy_path() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("s1-slot"), Instant::now());
        engine.running_provider_pins.insert(
            TabId::new("s1-slot"),
            crate::model::ProviderKind::new("claude"),
        );

        let outcome = engine.retry_resume_fallback("s1-slot", (24, 80), "fresh".to_string().into());

        assert!(matches!(outcome, ResumeFallbackOutcome::Retried { .. }));
        // Candidate and pin were torn down. The providers map cannot be seeded
        // without spawning a real process, so its assertion below cannot fail.
        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(!engine.providers.contains_key(TabIdRef::new("s1-slot")));
        assert!(
            !engine
                .running_provider_pins
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(
            !engine
                .pinned_provider_configs
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1-slot"))));
    }

    #[test]
    fn retry_uses_the_pinned_provider_not_the_tabs_own_row_provider() {
        // The pin must win the capture: a retargeted-while-live tab's pin differs
        // from its persisted row provider, so removal ahead of the capture would
        // rebuild the launch with the stale row provider instead.
        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "broken".to_string(),
            crate::config::ProviderCommandConfig {
                command: "dux-test-nonexistent-provider-zzz".to_string(),
                ..Default::default()
            },
        );
        engine.config.providers.commands.insert(
            "cat".to_string(),
            crate::config::ProviderCommandConfig {
                command: "cat".to_string(),
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("broken"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        // The pin must win the capture, not the row's own provider above.
        engine
            .running_provider_pins
            .insert(TabId::new("tab-1"), ProviderKind::new("cat"));
        engine
            .resume_fallback_candidates
            .insert(TabId::new("tab-1"), Instant::now());

        let outcome = engine.retry_resume_fallback("tab-1", (24, 80), "fresh".to_string().into());
        assert!(matches!(outcome, ResumeFallbackOutcome::Retried { .. }));
        assert!(
            !engine
                .running_provider_pins
                .contains_key(TabIdRef::new("tab-1"))
        );

        // Drain the async launch job's result and feed it back like the real loop.
        let mut saw_ready = false;
        for _ in 0..200 {
            if let Ok(event) = engine.worker_rx.try_recv() {
                match &event {
                    crate::worker::WorkerEvent::AgentLaunchReady(_) => saw_ready = true,
                    crate::worker::WorkerEvent::AgentLaunchFailed(data) => {
                        panic!(
                            "launch must have used the PINNED \"cat\" provider, not the \
                             tab's own row provider; got a launch failure instead: {}",
                            data.message
                        );
                    }
                    _ => {}
                }
                engine.process_worker_event(event);
                if saw_ready {
                    break;
                }
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(saw_ready, "the launch job never reported ready in time");
        assert!(
            engine.providers.contains_key(TabIdRef::new("tab-1")),
            "a successful relaunch with the pinned provider must populate `providers`"
        );
    }

    #[test]
    fn retry_rebuilds_an_extra_tab_launch_keyed_by_tab_id() {
        // A resumed EXTRA tab must retry fresh under its own tab id, not be
        // silently dropped because its key is not the one in the session's
        // slot.
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("tab-1"), Instant::now());

        let outcome = engine.retry_resume_fallback("tab-1", (24, 80), "fresh".to_string().into());

        assert!(matches!(outcome, ResumeFallbackOutcome::Retried { .. }));
        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("tab-1"))
        );
        assert!(engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("tab-1"))));
        assert!(!engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1"))));
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("tab-1")));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one engine, each step asserting on the state the previous step left"
    )]
    fn a_failed_fallback_relaunch_leaves_no_tab_keyed_state_behind() {
        // The retry tears the stale attempt down before dispatching the fresh
        // one, and the fresh one can fail, so any map the teardown missed would
        // stay in memory. Every map `clear_tab_runtime` clears is seeded below
        // and asserted empty; `AgentLaunch` cannot be seeded, because step 1
        // returns `InFlight` when it is set.
        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "broken".to_string(),
            crate::config::ProviderCommandConfig {
                command: "dux-test-nonexistent-provider-zzz".to_string(),
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        session.provider = ProviderKind::new("broken");
        engine.sessions.push(session);

        // Everything the launch that just died had left keyed by this tab id.
        engine
            .resume_fallback_candidates
            .insert(TabId::new("s1-slot"), Instant::now());
        engine.providers.insert(
            TabId::new("s1-slot"),
            crate::pty::PtyClient::spawn_with_env("cat", &[], tmp.path(), 24, 80, 1000, &[])
                .expect("spawn the stale attempt's PTY"),
        );
        engine
            .running_provider_pins
            .insert(TabId::new("s1-slot"), ProviderKind::new("codex"));
        engine.pinned_provider_configs.insert(
            TabId::new("s1-slot"),
            crate::engine::PinnedProviderConfig {
                config: crate::config::ProviderCommandConfig::default(),
                retired: false,
            },
        );
        engine.launched_drop_paste.insert(
            TabId::new("s1-slot"),
            crate::engine::LaunchedDropPaste {
                provider: "codex".to_string(),
                form: crate::config::WebDragDropPaste::SingleQuoted,
                command_name: "codex".to_string(),
            },
        );
        engine
            .pty_activity
            .insert("s1-slot".to_string(), Instant::now());
        engine
            .pty_input
            .insert("s1-slot".to_string(), Instant::now());
        engine.pty_used.insert("s1-slot".to_string());
        engine.needs_attention.insert(TabId::new("s1-slot"));
        engine.pty_progress.insert(
            TabId::new("s1-slot"),
            crate::pty::ProgressReport {
                working: true,
                at: Instant::now(),
            },
        );
        engine
            .agent_viewed
            .insert(TabId::new("s1-slot"), Instant::now());

        let outcome = engine.retry_resume_fallback("s1-slot", (24, 80), "fresh".to_string().into());
        assert!(matches!(outcome, ResumeFallbackOutcome::Retried { .. }));

        // Drive the launch to its FAILURE through the real event path, so this
        // asserts on the state a user is actually left holding.
        let mut saw_failed = false;
        for _ in 0..200 {
            if let Ok(event) = engine.worker_rx.try_recv() {
                if matches!(&event, crate::worker::WorkerEvent::AgentLaunchFailed(_)) {
                    saw_failed = true;
                }
                engine.process_worker_event(event);
                if saw_failed {
                    break;
                }
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(saw_failed, "the launch job never reported failure in time");

        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the stale attempt's PTY must not outlive the relaunch"
        );
        assert!(
            !engine
                .launched_drop_paste
                .contains_key(TabIdRef::new("s1-slot")),
            "a dead process must not keep publishing its drop-paste profile"
        );
        assert!(
            !engine
                .running_provider_pins
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(
            !engine
                .pinned_provider_configs
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(
            !engine.pty_activity.contains_key("s1-slot"),
            "stale activity would read as a working tab with no process"
        );
        assert!(
            !engine.pty_input.contains_key("s1-slot"),
            "stale input would read as a typing tab with no process"
        );
        assert!(
            !engine.pty_used.contains("s1-slot"),
            "a stale use mark would exempt the next run from the rapid-exit rule"
        );
        assert!(!engine.needs_attention.contains(TabIdRef::new("s1-slot")));
        assert!(
            !engine.pty_progress.contains_key(TabIdRef::new("s1-slot")),
            "a stale progress override leaves a spinner on a dead tab"
        );
        assert!(!engine.agent_viewed.contains_key(TabIdRef::new("s1-slot")));
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::AgentLaunch(TabId::new(
                "s1-slot"
            ))),
            "the failed relaunch must release its own in-flight key"
        );
    }

    #[test]
    fn retry_returns_not_candidate_when_not_a_candidate() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.sessions.push(session);
        // No resume_fallback_candidates entry seeded.

        let outcome = engine.retry_resume_fallback("s1-slot", (24, 80), "msg".to_string().into());

        assert!(matches!(outcome, ResumeFallbackOutcome::NotCandidate));
        assert!(!engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1"))));
    }

    #[test]
    fn retry_drops_stale_candidate_when_session_is_gone() {
        let (mut engine, _tmp) = test_engine();
        // Candidate present but no matching session.
        engine
            .resume_fallback_candidates
            .insert(TabId::new("ghost"), Instant::now());

        let outcome = engine.retry_resume_fallback("ghost", (24, 80), "msg".to_string().into());

        assert!(matches!(outcome, ResumeFallbackOutcome::NotCandidate));
        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("ghost"))
        );
    }
}
