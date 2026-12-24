use std::sync::mpsc::Sender;

use dux_core::config_reload_status::ConfigReloadOutcome;
use dux_core::engine::{
    AgentLaunchFailedOutcome, AgentLaunchReadyOutcome, AgentLaunchReadyView,
    BeginDeleteSessionOutcome, BeginDeleteSessionView, DeleteTerminalView, DispatchAgentLaunchView,
    EventReaction, FinishDeleteSessionView, ProjectPersistenceOutcome, ProjectPersistenceView,
    PrunedPty, PrunedPtyKind, StatusUpdate, WorktreeRemoval, closed_tab_exit_notice,
};
use dux_core::worker::ReviewCopyConsent;

use super::background_server::CompanionRouting;
use super::text_input::TextInput;
use super::{
    App, CenterMode, ChangedFilesAnswer, CpuWindow, DeleteReport, DrainedEventMetadata, FocusPane,
    FullscreenOverlay, InputTarget, LaunchView, LeftItem, PersistFinalOutcome,
    PrLookupFinalOutcome, PrLookupWait, PrReferenceResolutionAnswer, PromptState, PruneViewContext,
    StartupCommandLogFocus, StartupCommandLogPrompt, TuiCheckoutInspectOutcome,
    TuiConfigReloadOutcome, TuiDeleteOutcome, TuiServerFlipOutcome, WorktreesFinalOutcome,
    build_visual_rows, manager_selectable_rows, project_display_name,
    selectable_project_worktree_indices,
};
use crate::config::Config;
use crate::keybindings::Action;
use crate::model::{Project, ProviderKind, SessionSurface};
use crate::statusline::StatusTone;
use crate::theme::FocusState;
use crate::{git, logger};
use anyhow::Result;
use dux_core::engine::{Engine, ProjectChange, ProjectSave, WaitedSave};
use dux_core::ids::{SessionIdRef, TabId, TabIdRef};
use dux_core::model::{TerminalOwner, TerminalOwnerRef};
use dux_core::project_browser::leading_branch_for_project;
use dux_core::worker::{
    AgentLaunchKind, BrowserEntry, CreateAgentBranchInspection, CreateAgentRequest,
    NonDefaultBranchAction, ProjectPersistenceAction, ProjectWorktreeEntry, ResourceStats,
    WorkerEvent,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

impl PruneViewContext {
    pub(super) fn capture(app: &App) -> Self {
        let selected_session = app.selected_session().map(|session| session.id.clone());
        // The tab on screen when the strip was last drawn, if it has since
        // closed elsewhere: resolving focus now would already have moved on.
        let focused_tab = selected_session.as_ref().map(|session_id| {
            let now = app.session_tab_ids(session_id);
            match &app.last_tab_strip {
                Some(drawn) if drawn.session_id == *session_id && !now.contains(&drawn.focused) => {
                    drawn.focused.clone()
                }
                _ => app.focused_tab_id(session_id),
            }
        });
        // Extra tabs only: a closed tab's sentence comes from the prune itself,
        // and the slot tab's own exit is the agent's notice rather than a tab's.
        let tab_providers: HashMap<String, String> = app
            .engine
            .agent_tabs
            .iter()
            .map(|(id, tab)| (id.as_str().to_string(), tab.provider.as_str().to_string()))
            .collect();
        let selected_slot_tab = selected_session.as_ref().and_then(|session_id| {
            app.engine
                .sessions
                .iter()
                .find(|session| &session.id == session_id)
                .map(|session| session.slot_tab_id().as_str().to_string())
        });
        // The strip as last drawn when it is this agent's: a tab another screen
        // closed is already gone from the engine, but not from that drawing.
        let strip_before =
            selected_session
                .as_ref()
                .map_or_default(|session_id| match &app.last_tab_strip {
                    Some(drawn) if drawn.session_id == *session_id => drawn.tabs.clone(),
                    _ => app.session_tab_ids(session_id),
                });
        Self {
            selected_session,
            focused_tab,
            selected_slot_tab,
            tab_providers,
            strip_before,
        }
    }
}

impl DrainedEventMetadata {
    fn capture(event: &WorkerEvent) -> Self {
        Self {
            pr_lookup_completion: match event {
                WorkerEvent::PullRequestResolved {
                    status_op_id: Some(id),
                    result,
                } => Some((id.clone(), result.is_ok())),
                _ => None,
            },
            clone_completion: match event {
                WorkerEvent::RepositoryCloned {
                    status_op_id: Some(id),
                    result,
                    ..
                } => Some((
                    id.clone(),
                    matches!(
                        result,
                        Err(dux_core::clone_project::CloneOutcome::Refused(_)
                            | dux_core::clone_project::CloneOutcome::Failed(_))
                    ),
                )),
                _ => None,
            },
            checkout_inspect_completion: match event {
                WorkerEvent::NonDefaultBranchCheckoutCompleted {
                    status_op_id: Some(id),
                    ..
                }
                | WorkerEvent::CreateAgentBranchInspected {
                    status_op_id: Some(id),
                    ..
                }
                | WorkerEvent::CheckoutProjectDefaultBranchInspected {
                    status_op_id: Some(id),
                    ..
                }
                | WorkerEvent::InitialCommitCreated {
                    status_op_id: Some(id),
                    ..
                } => Some(id.clone()),
                _ => None,
            },
            reference_resolution: match event {
                WorkerEvent::PullRequestReferenceResolved {
                    raw_input,
                    repository,
                    result,
                    offer,
                    clone_unavailable,
                    status_op_id,
                } => Some(PrReferenceResolutionAnswer {
                    raw_input: raw_input.clone(),
                    repository: repository.clone(),
                    result: result.clone(),
                    offer: offer.clone(),
                    clone_unavailable: clone_unavailable.clone(),
                    status_op_id: status_op_id.clone(),
                }),
                _ => None,
            },
            changed_files_answer: match event {
                WorkerEvent::ChangedFilesReady {
                    outcome, worktree, ..
                } => Some(ChangedFilesAnswer {
                    worktree: worktree.clone(),
                    error: outcome.as_ref().err().cloned(),
                }),
                _ => None,
            },
        }
    }
}

/// Whether a drained worker reaction carries a checkout inspection on into a
/// default-branch checkout, which keeps the inspection's status op open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InspectFollowUp {
    /// The reaction dispatches the checkout; its own final closes the op.
    ChainsCheckout,
    /// Nothing follows; the inspection is done.
    Done,
}

/// How a project clone a draft was kept for ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloneEnding {
    /// It cloned; the draft is no longer needed.
    Cloned,
    /// It was refused or failed; the draft can be restored.
    RefusedOrFailed,
}

/// Whether a background server is serving when server settings change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackgroundServing {
    /// A listener is bound and keeps its old settings until restarted.
    Serving,
    /// Nothing is serving.
    Idle,
}

impl App {
    pub(crate) fn drain_events(&mut self) {
        self.in_row_pass(Self::drain_event_sources);
        // A terminal that exited, or a row a worker closed, takes its close
        // dialog with it.
        if self.close_dialog_whose_terminal_went() {
            self.mark_frame_dirty();
        }
    }

    fn drain_event_sources(&mut self) {
        // The release-notes payload rides its own channel (its keyed status
        // arrives on the engine channel below), so fold it in on the same tick.
        self.drain_notes_fetch();
        self.drain_unpushed_count();
        self.drain_folder_files();
        self.drain_project_worktree_files();
        self.drain_project_delete_worktrees();
        self.drain_rename_pushed_probe();
        self.drain_pr_clone_folder_check();
        self.drain_uncommitted_files();
        self.drain_ui_jobs();
        self.drain_branch_listing();
        self.drain_pending_diff();
        self.drain_changes_tree_work();
        self.drain_worker_events();
        self.apply_resume_fallback_sweep();
        self.apply_reaped_terminations();
        let maintenance = self.apply_pruned_pty_events();
        self.note_companion_maintenance(&maintenance);
        self.retire_spent_fallback_claims();
        self.refresh_resource_monitor_if_due();
        self.engine.sync_has_active_processes();
    }

    fn apply_pruned_pty_events(&mut self) -> dux_core::background_serve::DrainedMaintenance {
        let context = PruneViewContext::capture(self);
        let pruned = self.engine.prune_exited_ptys();
        if !pruned.is_empty() {
            self.mark_frame_dirty();
        }
        let reported_prunes = if self.background_server_is_serving() {
            pruned.clone()
        } else {
            Vec::new()
        };
        self.apply_pruned_agent_tabs(&pruned, &context);
        let reported = self.apply_selected_agent_exit(&pruned, &context);
        self.apply_unselected_agent_exits(&pruned, reported.as_deref());
        self.apply_pruned_terminals(&pruned);
        let foregrounds_changed = self.engine.refresh_terminal_foregrounds();
        if foregrounds_changed {
            // A terminal row's label is its foreground command.
            self.mark_frame_dirty();
        }
        dux_core::background_serve::DrainedMaintenance {
            pruned: reported_prunes,
            foregrounds_changed,
            closing_left: false,
        }
    }

    fn refresh_resource_monitor_if_due(&mut self) {
        if let PromptState::ResourceMonitor {
            ref last_refresh, ..
        } = self.prompt
            && last_refresh.elapsed() >= Duration::from_secs(2)
        {
            self.engine.spawn_resource_stats_worker();
        }
    }

    pub(super) fn apply_pruned_agent_tabs(
        &mut self,
        pruned: &[PrunedPty],
        context: &PruneViewContext,
    ) {
        let mut rebuild_needed = false;
        for pty in pruned.iter().filter(|pty| pty.kind == PrunedPtyKind::Agent) {
            rebuild_needed |= self.apply_pruned_agent_tab(pty, context);
        }
        if rebuild_needed {
            self.rebuild_left_items();
        }
    }

    fn apply_pruned_agent_tab(&mut self, pty: &PrunedPty, context: &PruneViewContext) -> bool {
        let Some(session_id) = session_owner_id(pty) else {
            return false;
        };
        let was_focused_tab = if context.selected_session.as_deref() == Some(session_id)
            && context.focused_tab.as_deref() == Some(pty.id.as_str())
        {
            FocusState::Focused
        } else {
            FocusState::Unfocused
        };
        let support_provider = (!self
            .engine
            .is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(&pty.id)))
        .then(|| {
            context
                .tab_providers
                .get(&pty.id)
                .cloned()
                .unwrap_or_default()
        });
        if pty.tab_closed {
            self.apply_closed_agent_tab(pty, session_id, was_focused_tab, context);
            true
        } else {
            self.apply_exited_agent_tab(support_provider, was_focused_tab);
            false
        }
    }

    fn apply_closed_agent_tab(
        &mut self,
        pty: &PrunedPty,
        session_id: &str,
        tab_focus: FocusState,
        context: &PruneViewContext,
    ) {
        // The prune's own account of the close, in the sentence the browser
        // gets: the row is gone, so nothing here could look these facts up.
        if let Some(closed) = &pty.closed_tab {
            self.set_info(closed_tab_exit_notice(closed));
        }
        if tab_focus == FocusState::Unfocused {
            return;
        }
        // The closed tab was on screen, so the view lands beside where it was;
        // a neighbour that is gone too falls back to the first live tab.
        let strip_now = self.session_tab_ids(session_id);
        let target = dux_core::agent_tabs::tab_after_close(&context.strip_before, &pty.id)
            .filter(|id| strip_now.iter().any(|now| now == id))
            .map(str::to_string)
            .or_else(|| self.engine.first_live_tab(session_id))
            .unwrap_or_else(|| session_id.to_string());
        self.set_focused_tab(session_id, &target);
        if self.focused_surface() == SessionSurface::Agent {
            self.reset_raw_input_state();
            self.fullscreen_overlay = FullscreenOverlay::None;
            if pty.agent_detached {
                self.focus = FocusPane::Left;
            }
        }
    }

    fn apply_exited_agent_tab(&mut self, support_provider: Option<String>, tab_focus: FocusState) {
        if let Some(provider) = support_provider {
            self.set_info(dux_core::status_text!["Tab (", n(provider), ") exited."]);
        }
        if self.input_target == InputTarget::Agent
            && self.focused_surface() == SessionSurface::Agent
            && tab_focus == FocusState::Focused
        {
            self.reset_raw_input_state();
        }
    }

    /// Report the selected agent's own exit, and answer with the pty it spoke
    /// for so the workspace-wide sweep does not say it twice.
    fn apply_selected_agent_exit(
        &mut self,
        pruned: &[PrunedPty],
        context: &PruneViewContext,
    ) -> Option<String> {
        let current_id = self.selected_session().map(|session| session.id.clone())?;
        let slot_before_prune = context.selected_slot_tab.as_deref();
        let pty = pruned
            .iter()
            .find(|pty| is_agent_exit_prune(&self.engine, pty, &current_id, slot_before_prune))?;
        let focused = self.focused_tab_id(&current_id);
        if !self
            .engine
            .is_slot_tab_of(SessionIdRef::new(&current_id), TabIdRef::new(&focused))
            && self.engine.providers.contains_key(TabIdRef::new(&focused))
        {
            return None;
        }
        self.apply_selected_agent_exit_status(pty);
        Some(pty.id.clone())
    }

    /// Say that an agent's last live tab exited even when the user is looking at
    /// a different agent: a detached agent is a fact about the workspace.
    fn apply_unselected_agent_exits(&mut self, pruned: &[PrunedPty], reported: Option<&str>) {
        let key = self.bindings.label_for(Action::ReconnectAgent);
        // quote-ok: a key label, which is not a listed kind of name.
        let remedy = format!(
            "Select the agent and press \"{key}\" to relaunch it, or run \
             force-reconnect-agent from the palette to start a fresh session."
        );
        let notices: Vec<dux_core::status_text::StatusText> = pruned
            .iter()
            .filter(|pty| {
                pty.kind == PrunedPtyKind::Agent
                    && pty.agent_detached
                    && reported != Some(pty.id.as_str())
            })
            .map(|pty| dux_core::engine::detached_agent_notice(pty, &remedy))
            .collect();
        for notice in notices {
            self.set_warning(notice);
        }
    }

    fn apply_selected_agent_exit_status(&mut self, pty: &PrunedPty) {
        let key = self.bindings.label_for(Action::ReconnectAgent);
        if self.focused_surface() != SessionSurface::Agent {
            // quote-ok: a key label, which is not a listed kind of name.
            self.set_info(dux_core::engine::agent_exit_with_companion_notice(
                pty,
                &format!("Press \"{key}\" to relaunch the agent."),
            ));
            return;
        }
        self.log_minimal_agent_exit(pty);
        let status = pruned_agent_exit_message(pty, &key);
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.focus = FocusPane::Left;
        // A read error is dux killing the agent, not the agent ending, so it
        // reads as an error even though it left no exit status behind to say so.
        if pty.exit_success == Some(false) || pty.read_error.is_some() {
            self.set_error(status);
        } else {
            self.set_info(status);
        }
    }

    fn log_minimal_agent_exit(&self, pty: &PrunedPty) {
        if !pty.is_minimal || pty.output_excerpt.trim().is_empty() {
            return;
        }
        if let Some(current) = self.selected_session() {
            let branch = current.display_label();
            let provider = self
                .engine
                .running_provider_for(current)
                .as_str()
                .to_string();
            logger::error(&format!(
                "Agent CLI process for agent \"{branch}\" ({provider}) exited. Full captured output:\n{}",
                pty.output_excerpt
            ));
        }
    }

    fn apply_pruned_terminals(&mut self, pruned: &[PrunedPty]) {
        let exited_terminal_ids: Vec<&str> = pruned
            .iter()
            .filter(|pty| pty.kind == PrunedPtyKind::Terminal)
            .map(|pty| pty.id.as_str())
            .collect();
        if exited_terminal_ids.is_empty() {
            return;
        }
        // The list first, so a row whose first tab exited is found by the tab
        // that is first now, as closing a tab from a dialog finds it.
        self.rebuild_left_items();
        if let Some(active_id) = self.active_terminal_id.clone()
            && exited_terminal_ids.contains(&active_id.as_str())
        {
            self.land_beside_a_closed_terminal(&active_id);
            if self.input_target == InputTarget::Terminal {
                self.input_target = InputTarget::None;
            }
            self.fullscreen_overlay = FullscreenOverlay::None;
            // Under the card this surface is not shown the agent's terminals.
            if self.agent_row_card().is_none() {
                self.set_info("Terminal exited. Press the terminal key to launch a new one.");
            }
        }
        self.reconcile_center_target();
    }

    pub(super) fn drain_worker_events(&mut self) {
        while self.drain_one_worker_event() {}
    }

    /// Apply the next worker event, if one is waiting, and say whether it did.
    /// One at a time is what a test needs to read the line between a
    /// dispatched busy and the worker's final.
    pub(super) fn drain_one_worker_event(&mut self) -> bool {
        let Ok(event) = self.engine.worker_rx.try_recv() else {
            return false;
        };
        // A drained event is a redraw source whatever it turns out to be.
        self.mark_frame_dirty();
        let metadata = DrainedEventMetadata::capture(&event);
        self.disarm_tui_launch_for_failed_event(&event);
        let reaction = self.engine.process_worker_event(event);
        self.note_changed_files_owner(&metadata);
        let chains_forward = if matches!(
            reaction,
            EventReaction::DispatchProjectDefaultBranchCheckout { .. }
        ) {
            InspectFollowUp::ChainsCheckout
        } else {
            InspectFollowUp::Done
        };
        let routing = self.companion_routing();
        self.notify_companion(&reaction);
        self.apply_routed_reaction(reaction, &routing);
        self.apply_drained_event_metadata(metadata, chains_forward);
        self.note_held_standalone_refusals();
        true
    }

    /// A changed-files read for the watched worktree is what the engine just
    /// applied, so the lists belong to it; recorded before the reaction runs.
    fn note_changed_files_owner(&mut self, metadata: &DrainedEventMetadata) {
        let Some(answer) = &metadata.changed_files_answer else {
            return;
        };
        if answer.error.is_some() {
            return;
        }
        let watched = self.engine.watched_worktree_path();
        if watched.as_deref() == Some(answer.worktree.as_path()) {
            self.changes_tree.lists_for = self.engine.watched_session_id.clone();
        }
    }

    fn apply_resume_fallback_sweep(&mut self) {
        if self.engine.resume_fallback_candidates.is_empty() {
            return;
        }
        let sweep_size = self.pty_size_for_launch();
        for reaction in self.engine.sweep_resume_fallbacks(sweep_size) {
            self.mark_frame_dirty();
            let routing = self.companion_routing();
            self.notify_companion(&reaction);
            self.apply_routed_reaction(reaction, &routing);
        }
    }

    /// Apply one reaper pass: dispatch worktree removals waiting on a dead
    /// process, and deliver completed detach and close outcomes to the status line.
    pub(crate) fn apply_reaped_terminations(&mut self) {
        let closing = self.closing_ids();
        let reaped = self.engine.reap_terminating_ptys();
        // The list and the strips drew what was closing; what left goes from them,
        // and from the browsers a background server serves.
        self.after_closing_left(&closing);
        if reaped.closing_left {
            self.note_companion_maintenance(&dux_core::background_serve::DrainedMaintenance {
                closing_left: true,
                ..Default::default()
            });
        }
        for removal in reaped.removals {
            self.mark_frame_dirty();
            let _busy = self.engine.dispatch_deferred_worktree_removal(removal);
        }
        // A detach's or a close's spinner is retired by what happened to the child,
        // not by a timer; the reaper is the only place that knows how it ended.
        // A waiting close's busy said again names its tab as the strip reads now.
        for reaction in reaped
            .finals
            .into_iter()
            .map(dux_core::engine::ResolvedFinal::into_reaction)
            .chain(
                reaped
                    .busies
                    .into_iter()
                    .map(dux_core::engine::EventReaction::Status),
            )
        {
            self.mark_frame_dirty();
            let routing = self.companion_routing();
            self.notify_companion(&reaction);
            self.apply_routed_reaction(reaction, &routing);
        }
        // Tabs a recreate stopped start again once the pass above has seen the
        // last of them go, through the same launch path a resume fallback takes.
        if self.engine.pending_tab_restarts.is_empty() {
            return;
        }
        let restarts = self
            .engine
            .sweep_recreate_restarts(self.pty_size_for_launch());
        for reaction in restarts.launches.into_iter().chain(
            restarts
                .finals
                .into_iter()
                .map(dux_core::engine::ResolvedFinal::into_reaction),
        ) {
            self.mark_frame_dirty();
            let routing = self.companion_routing();
            self.notify_companion(&reaction);
            self.apply_routed_reaction(reaction, &routing);
        }
    }

    fn disarm_tui_launch_for_failed_event(&mut self, event: &WorkerEvent) {
        match event {
            WorkerEvent::AgentLaunchFailed(data) => {
                self.tui_launched_ptys.remove(data.request.tab_id.as_str());
                // A create's failed launch is taken back, so it is a refusal.
                if let AgentLaunchKind::Create { status_op_id, .. } = &data.request.kind {
                    self.notes.create_agent_started_here = false;
                    self.pull_request_create = None;
                    self.standalone_create_refused(status_op_id);
                }
            }
            WorkerEvent::CreateAgentFailed {
                message,
                status_op_id,
                ..
            } => {
                self.notes.create_agent_started_here = false;
                // A question keeps the request: the reply reopens the prompt on it.
                if message.ask().is_none() {
                    self.pull_request_create = None;
                }
                self.standalone_create_refused(status_op_id);
            }
            _ => {}
        }
    }

    fn apply_drained_event_metadata(
        &mut self,
        metadata: DrainedEventMetadata,
        follow_up: InspectFollowUp,
    ) {
        if let Some(answer) = metadata.changed_files_answer {
            self.apply_changed_files_refresh_outcome(&answer.worktree, answer.error);
        }
        if let Some(answer) = metadata.reference_resolution {
            self.apply_pr_reference_resolution_answer(answer);
        }
        if let Some(completion) = metadata.pr_lookup_completion {
            self.resolve_pr_lookup_completion(completion);
        }
        if let Some(id) = metadata.checkout_inspect_completion {
            self.resolve_checkout_inspect_completion(&id, follow_up);
        }
        if let Some((id, refused_or_failed)) = metadata.clone_completion {
            self.settle_clone_draft(
                &id,
                if refused_or_failed {
                    CloneEnding::RefusedOrFailed
                } else {
                    CloneEnding::Cloned
                },
            );
        }
    }

    /// A clone this form started has answered: keep its draft for the next open
    /// when it was refused or failed, and drop it otherwise; the clone is on disk.
    fn settle_clone_draft(&mut self, op_id: &str, ending: CloneEnding) {
        let Some(draft) = self.clone_draft.as_mut() else {
            return;
        };
        if draft.op_id != op_id {
            return;
        }
        if ending == CloneEnding::RefusedOrFailed {
            draft.restorable = true;
        } else {
            self.clone_draft = None;
        }
    }

    fn apply_pr_reference_resolution_answer(&mut self, answer: PrReferenceResolutionAnswer) {
        let current = self.pending_pr_reference_op.as_deref() == answer.status_op_id.as_deref()
            && answer.status_op_id.is_some();
        if current {
            self.pending_pr_reference_op = None;
            self.apply_pull_request_reference_resolution(
                answer.raw_input,
                &answer.repository,
                answer.result,
                answer.offer,
                answer.clone_unavailable,
            );
        }
        if let Some(id) = answer.status_op_id
            && let Some(op) = self.pending_pr_lookup_ops.remove(&id)
        {
            self.apply_reaction(op.resolve(&PrLookupFinalOutcome::HandedOff).into_reaction());
        }
    }

    fn resolve_pr_lookup_completion(&mut self, completion: (String, bool)) {
        let (id, succeeded) = completion;
        // The lookup that answered is no longer the one this screen awaits,
        // whether the answer opened a prompt or reported a failure.
        if self.pending_pr_lookup_op == PrLookupWait::ThisScreen(id.clone()) {
            self.pending_pr_lookup_op = PrLookupWait::Nothing;
        }
        if let Some(op) = self.pending_pr_lookup_ops.remove(&id) {
            let outcome = if succeeded {
                PrLookupFinalOutcome::HandedOff
            } else {
                PrLookupFinalOutcome::Failed
            };
            self.apply_reaction(op.resolve(&outcome).into_reaction());
        }
    }

    fn resolve_checkout_inspect_completion(&mut self, id: &str, follow_up: InspectFollowUp) {
        if follow_up == InspectFollowUp::Done
            && let Some(op) = self.pending_checkout_inspect_ops.remove(id)
        {
            self.apply_reaction(op.resolve(&TuiCheckoutInspectOutcome::Done).into_reaction());
        }
    }

    /// Apply a reaction this surface minted itself, or one nothing else has fanned
    /// out yet. Routes against the LIVE pending-op maps, unlike the drain.
    pub(super) fn apply_reaction(&mut self, reaction: EventReaction) {
        let routing = self.companion_routing();
        self.apply_routed_reaction(reaction, &routing);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per EventReaction variant, each handing its fields to the method that applies them"
    )]
    pub(super) fn apply_routed_reaction(
        &mut self,
        reaction: EventReaction,
        routing: &CompanionRouting,
    ) {
        // Origin routing: a reaction's follow-up belongs to whichever surface asked
        // for it (see `owner_of_reaction`); a `Multi` routes every leaf here.
        if routing.companion_owns(&reaction) {
            // The web's follow-up ran during the fanout and can have mutated the
            // workspace (`engine.projects`), so re-derive this surface's view.
            self.notes.companion_followup_ran = true;
            if let EventReaction::BeginDeleteSessionView(view) = &reaction {
                self.forget_agent_the_companion_deleted(&view.session_id);
            }
            return;
        }
        match reaction {
            // A changed setting is news for the browsers; this surface reads it live.
            EventReaction::Nothing | EventReaction::SettingsChanged => {}
            // The terminal UI reads `Engine::gh_status` live when it gates a
            // pull-request command; only a clone form's destination is held.
            EventReaction::GhAvailabilityChanged { .. } | EventReaction::GithubFactsChanged => {
                self.refresh_clone_destination_suggestion();
            }
            EventReaction::Status(update) => self.apply_status_update(update),
            EventReaction::ClearStatus(key) => {
                // The `Final::Clear` outcome of a StatusOp: dismiss the keyed
                // entry with no replacement message.
                self.status.clear(&key, None);
            }
            EventReaction::StopProgramsSettled(settle) => {
                self.stop_programs_settled(&settle);
            }

            EventReaction::Multi(reactions) => {
                // The same verdict source for every leaf: re-deriving it here
                // would read maps the companion's fanout may already have emptied.
                for r in reactions {
                    self.apply_routed_reaction(r, routing);
                }
            }
            EventReaction::RebuildLeftItems => self.rebuild_left_items(),
            EventReaction::ReloadChangedFiles => self.reload_changed_files(),
            EventReaction::ClampFilesCursor => {
                // A fresh changed-files read: expanded folders follow it before
                // the cursor is clamped to the rows that result.
                self.reconcile_changes_tree();
                self.clamp_files_cursor();
            }

            EventReaction::AgentLaunchReadyView(boxed) => {
                self.apply_agent_launch_ready_view(*boxed);
            }
            EventReaction::AgentLaunchFailedView(boxed) => {
                self.apply_agent_launch_failed_view(*boxed);
            }

            EventReaction::BrowserEntriesArrived { dir, entries } => {
                self.apply_browser_entries(&dir, entries);
            }
            EventReaction::ProjectWorktreesArrived {
                project_id,
                result,
                status_op_id,
            } => {
                self.apply_project_worktrees_arrived(&project_id, result, status_op_id);
            }

            EventReaction::ManageableWorktreesArrived {
                project_id,
                result,
                leftovers,
                others,
                status_op_id,
            } => {
                self.apply_manageable_worktrees_arrived(
                    &project_id,
                    result,
                    others,
                    leftovers,
                    status_op_id,
                );
            }

            EventReaction::OpenNewAgentPromptForPr { pr, status_op_id } => {
                // The prompt belongs to the lookup this screen dispatched last;
                // an answer to one it has replaced since, by another lookup or
                // by a lookup by link, opens nothing, and neither does one that
                // arrives over a dialog or an overlay they opened.
                let replaced = match (&self.pending_pr_lookup_op, status_op_id.as_deref()) {
                    (PrLookupWait::ThisScreen(dispatched), Some(id)) => dispatched != id,
                    // Still held here, so this screen started it and has
                    // stopped awaiting it since.
                    (PrLookupWait::Nothing, Some(id)) => {
                        self.pending_pr_lookup_ops.contains_key(id)
                    }
                    (_, None) => false,
                };
                let wanted = !replaced;
                let blocked = !matches!(self.prompt, PromptState::None)
                    || self.help_scroll.is_some()
                    || self.macro_bar.is_some()
                    || self.fullscreen_overlay != FullscreenOverlay::None;
                if wanted && !blocked {
                    self.apply_open_new_agent_prompt_for_pr(&pr);
                }
            }
            EventReaction::WorktreeRemoveSucceeded {
                session_id,
                branches,
                our_busy_message: _,
            } => {
                self.apply_worktree_remove_succeeded(&session_id, branches);
            }
            EventReaction::WorktreeRemoveFailed {
                session_id,
                message,
            } => {
                self.apply_worktree_remove_failed(&session_id, message);
            }
            EventReaction::WorktreeRemoveKept {
                session_id,
                reason,
                said,
                branches: _,
            } => {
                if let Some(op) = self.pending_delete_ops.remove(&session_id) {
                    let outcome = TuiDeleteOutcome::Kept { reason, said };
                    self.apply_reaction(op.resolve(&outcome).into_reaction());
                }
            }
            EventReaction::WorktreeRemoveWaiting {
                session_id,
                message,
            } => {
                // The delete's own spinner says what the removal is waiting for.
                if let Some(op) = self.pending_delete_ops.get(&session_id) {
                    let progress = op.progress(message);
                    self.apply_reaction(EventReaction::Status(progress));
                }
            }

            EventReaction::ResourceStatsArrived(stats, was_baseline) => {
                self.apply_resource_stats(
                    stats,
                    if was_baseline {
                        CpuWindow::Short
                    } else {
                        CpuWindow::Full
                    },
                );
            }

            EventReaction::AddProjectAfterBranchCheckout {
                path,
                name,
                target_branch,
                leading_branch,
                status_op_id: _,
            } => {
                self.apply_add_project_after_branch_checkout(
                    &path,
                    &name,
                    &target_branch,
                    leading_branch,
                );
            }

            EventReaction::AddProjectAfterInitialCommit {
                path,
                name,
                branch,
                leading_branch,
                initialized_repo,
                seeded_gitignore,
                seed_warning,
                status_op_id: _,
            } => {
                self.apply_add_project_after_initial_commit(
                    &path,
                    &name,
                    branch,
                    leading_branch,
                    (initialized_repo, seeded_gitignore, seed_warning),
                );
            }

            EventReaction::AddProjectAfterClone(done) => {
                // The engine adds the project and dispatches the agent; this
                // surface shows what it says and owns the agent it starts.
                let create = dux_core::engine::InFlightKey::CreateAgent;
                let was_in_flight = self.engine.is_in_flight(&create);
                let finished = self.engine.finish_clone(&done);
                if !was_in_flight && self.engine.is_in_flight(&create) {
                    self.notes.create_agent_started_here = true;
                }
                self.apply_routed_reaction(finished, routing);
            }

            EventReaction::ContinueCreateAgentAfterInspection {
                project,
                inspection,
            } => {
                self.apply_continue_create_agent_after_inspection(project, inspection);
            }
            EventReaction::DispatchProjectDefaultBranchCheckout {
                project,
                default_branch,
                status_op_id,
            } => {
                self.apply_dispatch_project_default_branch_checkout(
                    project,
                    default_branch,
                    status_op_id,
                );
            }

            EventReaction::TailscaleModeApplied { mode, outcome } => {
                self.apply_tailscale_mode_outcome(mode, outcome);
            }
            EventReaction::ApplyReloadedConfig(boxed) => {
                self.apply_reloaded_config_reaction(*boxed);
            }
            EventReaction::OpenConfigReloadFailedModal(message) => {
                self.apply_open_config_reload_failed_modal(message);
            }
            EventReaction::ConfigAdopted {
                before,
                github_was_enabled,
                error,
            } => self.apply_config_adopted(
                &before,
                if github_was_enabled {
                    dux_core::engine::GithubIntegration::Enabled
                } else {
                    dux_core::engine::GithubIntegration::Disabled
                },
                error,
            ),

            EventReaction::ProjectPersistenceOutcome(boxed) => {
                self.apply_project_persistence_outcome(*boxed);
            }

            EventReaction::StartupLogsArrived {
                scope_label,
                listing,
            } => {
                self.apply_startup_logs_arrived(scope_label, listing);
            }

            EventReaction::StartupLogContentArrived { path, result } => {
                self.apply_startup_command_log_content(&path, result);
            }

            EventReaction::FinishDeleteSessionView(view) => {
                self.apply_finish_delete_session_view(*view);
            }

            EventReaction::BeginDeleteSessionView(view) => {
                self.apply_begin_delete_session_view(*view);
            }

            EventReaction::DispatchAgentLaunchView(view) => {
                self.apply_dispatch_agent_launch_view(*view);
            }

            EventReaction::DeleteTerminalView(view) => {
                self.apply_delete_terminal_view(&view);
            }

            EventReaction::ServerFlipPreflightReady {
                result,
                warning,
                startup,
            } => {
                self.apply_server_flip_preflight(result, warning, startup);
            }

            EventReaction::BackgroundServerPreflightReady {
                result,
                warning,
                startup,
            } => {
                self.apply_background_server_preflight(result, warning, startup);
            }
        }
    }

    /// Show one status the engine raised, after the side effects its key or its
    /// ask owes this surface first.
    fn apply_status_update(&mut self, update: StatusUpdate) {
        let StatusUpdate {
            tone,
            message,
            segments,
            key,
            scope,
            quiet_on,
            ask,
            ..
        } = update;
        // A final ends whatever a change still holds under its key, shown or not.
        if tone != StatusTone::Busy
            && let Some(key) = &key
        {
            self.engine.attachments.finish_key(key);
            self.stop_programs_ended(key);
        }
        // A status minted for one web connection is that browser's news, not
        // this surface's: the terminal's line never shows what only a browser
        // asked to be told.
        if matches!(scope, dux_core::statusline::StatusScope::Connection(_)) {
            return;
        }
        // A worktree kept for the programs in it asks whether to stop them.
        if let Some(dux_core::status_text::StatusAsk::StopPrograms(question)) = &ask {
            // A question a heard settle closes is not worth showing: nothing answers it.
            if self.ask_stop_programs((**question).clone()) {
                if let Some(key) = &key {
                    self.status.clear(key, None);
                }
                return;
            }
        }
        // A clone or add this surface started that stopped short of the agent for
        // want of the review-copy agreement leaves its project behind.
        if let Some(dux_core::status_text::StatusAsk::ReviewCopy(question)) = &ask {
            self.reopen_pull_request_after_clone(question);
        }
        // A refused create that asks for a review copy is answered in the name
        // prompt and retires its spinner; one not dispatched here still reports.
        if let Some(dux_core::status_text::StatusAsk::ReviewCopy(question)) = ask
            && let Some(key) = &key
            && self
                .pull_request_create
                .as_ref()
                .is_some_and(|(pending, _)| pending == key)
            && let Some((_, request)) = self.pull_request_create.take()
        {
            self.status.clear(key, None);
            self.reopen_name_prompt_for_review_copy(request, question.warned, question.warning);
            return;
        }
        // Only an INFO may be withheld: a warning, an error and a spinner all
        // report something the screen cannot be standing in for.
        if quiet_on.tui && tone == StatusTone::Info {
            // A keyed final still takes its spinner down: the sentence goes, and a
            // sticky busy that refuses to go leaves the sentence shown instead.
            let stranded = match &key {
                Some(key) => !self.status.clear(key, None),
                None => false,
            };
            if !stranded {
                return;
            }
        }
        // A commit's final: a landed commit clears the typed message, a
        // refused one leaves it for another try.
        if tone != StatusTone::Busy
            && let (Some(key), Some((pending, committed))) = (&key, &self.pending_commit)
            && key == pending
        {
            // Only the message that was committed is cleared: one typed
            // since, for the next commit, stays.
            if tone == StatusTone::Info && self.commit_input.text == *committed {
                self.commit_input.clear();
            }
            self.pending_commit = None;
        }
        // Info entries auto-clear; Busy persists until replaced; warnings and
        // errors persist until the next status.
        let text = dux_core::status_text::StatusText::from_parts(message, segments);
        self.status.set_scoped(
            Instant::now(),
            key,
            tone,
            text,
            dux_core::statusline::StatusScope::All,
            dux_core::statusline::Stickiness::Dismisses,
        );
    }

    fn apply_add_project_after_branch_checkout(
        &mut self,
        path: &str,
        name: &str,
        target_branch: &str,
        leading_branch: String,
    ) {
        let display_name = project_display_name(name, path);
        let status_message = dux_core::status_text![
            "Checked out ",
            q(target_branch),
            " and added project ",
            q(&display_name),
            " to workspace."
        ];
        if let Err(error) = self.finish_add_project_with_status(
            path,
            name,
            target_branch.to_string(),
            leading_branch,
            status_message,
        ) {
            self.set_error(format!("{error:#}"));
        }
    }

    fn apply_add_project_after_initial_commit(
        &mut self,
        path: &str,
        name: &str,
        branch: String,
        leading_branch: String,
        setup: (bool, bool, Option<String>),
    ) {
        let (initialized_repo, seeded_gitignore, seed_warning) = setup;
        let display_name = project_display_name(name, path);
        let repo = match (initialized_repo, seeded_gitignore) {
            (true, true) => RepoSetup::InitializedWithGitignore,
            (true, false) => RepoSetup::Initialized,
            (false, _) => RepoSetup::Existing,
        };
        let status_message = initial_commit_project_status(&display_name, repo);
        if let Err(error) =
            self.finish_add_project_with_status(path, name, branch, leading_branch, status_message)
        {
            self.set_error(format!("{error:#}"));
        }
        if let Some(warning) = seed_warning {
            self.set_warning(warning);
        }
    }

    /// Save the branch the inspection found for `project` on a worker, then
    /// carry on with the create; a project removed meanwhile is left alone.
    fn apply_continue_create_agent_after_inspection(
        &mut self,
        project: Project,
        inspection: CreateAgentBranchInspection,
    ) {
        let project_name = project.name.clone();
        let project_id = project.id.clone();
        let base = inspection.leading_branch.clone();
        let db_path = self.engine.paths.sessions_db_path.clone();
        self.spawn_ui_job(
            crate::app::ui_jobs::UiJob {
                busy: dux_core::status_text![
                    "Saving the branch dux found for project ",
                    q(project_name.clone()),
                    "\u{2026}"
                ],
                stopped: dux_core::status_text![
                    "dux could not finish saving the branch it found for project ",
                    q(&project_name),
                    "; dux.log has the details."
                ],
            },
            move || save_project_base(&db_path, &project_id, &base),
            move |app: &mut App, saved: Option<Result<BaseSaved, String>>| {
                app.continue_after_base_saved(project, inspection, saved);
            },
        );
    }

    fn continue_after_base_saved(
        &mut self,
        project: Project,
        inspection: CreateAgentBranchInspection,
        saved: Option<Result<BaseSaved, String>>,
    ) {
        let project_name = project.name.clone();
        // The project as the workspace has it now decides whether the create
        // goes on; a row the database no longer holds was only not written.
        if !self.engine.projects.iter().any(|p| p.id == project.id) {
            self.set_info(dux_core::status_text![
                "No agent was started: project ",
                q(&project_name),
                " was removed while dux was saving the branch it found."
            ]);
            return;
        }
        // A job that stopped before answering already said so on the line; nothing
        // here knows whether it saved the branch, so nothing here says more.
        let Some(saved) = saved else {
            return;
        };
        let mut failure: Option<dux_core::status_text::StatusText> = None;
        match saved {
            Ok(BaseSaved::Saved) => {
                let mut candidate = self.engine.config.clone();
                candidate.projects = self.rebuilt_config_projects();
                let subject = dux_core::status_text!["the branch of project ", q(project_name)];
                match self.engine.save_config_waited(candidate.clone(), subject) {
                    WaitedSave::Saved => self.engine.config.projects = candidate.projects,
                    WaitedSave::NotSaved(error) => {
                        self.engine.config.projects = candidate.projects;
                        failure = Some(
                            format!(
                                "Project branch was detected, but config.toml could not be \
                                 updated: {error}"
                            )
                            .into(),
                        );
                    }
                    WaitedSave::InTheWay(refusal) => {
                        failure = Some(dux_core::status_text![
                            "Project branch was detected, but config.toml was not updated. ",
                            self.engine.terminal_refusal(&refusal)
                        ]);
                    }
                    WaitedSave::StillWriting(busy) => {
                        self.apply_reaction(EventReaction::Status(busy));
                    }
                }
            }
            Err(error) => {
                failure = Some(
                    format!(
                        "Project branch was detected, but the session database could not be \
                         updated: {error}"
                    )
                    .into(),
                );
            }
            Ok(BaseSaved::ProjectGone) => {}
        }
        if let Some(blocker) = self.job_dialog_blocker() {
            self.set_info(dux_core::status_text![
                "The new agent's name prompt for project ",
                q(&project_name),
                format!(
                    " was not opened because {blocker}. Start the agent again when you are ready."
                )
            ]);
        } else {
            self.continue_create_agent_after_branch_inspection(project, inspection);
            self.set_info(dux_core::status_text![
                "Branch check complete for ",
                q(&project_name),
                ". Confirm or edit the agent name to continue."
            ]);
        }
        // A failure is said last: any sentence arriving after one already on the
        // line retires it, and this one is what the user has to act on.
        if let Some(failure) = failure {
            self.set_error(failure);
        }
    }

    fn apply_dispatch_project_default_branch_checkout(
        &mut self,
        project: Project,
        default_branch: String,
        status_op_id: Option<String>,
    ) {
        let action = NonDefaultBranchAction::CheckoutProjectDefault {
            project: project.clone(),
        };
        let path = action.repo_path().to_string();
        if let Some(id) = &status_op_id
            && let Some(op) = self.pending_checkout_inspect_ops.get(id)
        {
            let progress = op.progress(dux_core::status_text![
                "Checking out ",
                q(&default_branch),
                format!(" in {path} for the selected project...")
            ]);
            self.apply_reaction(EventReaction::Status(progress));
        }
        self.dispatch_non_default_branch_checkout(
            NonDefaultBranchAction::CheckoutProjectDefault { project },
            default_branch,
            "for the selected project",
            status_op_id,
        );
    }

    pub(crate) fn apply_reloaded_config_reaction(&mut self, config: Config) {
        let before = self.engine.config.clone();
        self.apply_reloaded_config(config);
        let outcome = TuiConfigReloadOutcome::Applied;
        // A reload dux asked for after writing the file itself is nobody's
        // news.
        let quiet = self.engine.reload_origin.last_reload_was_own();
        if let Some(op) = self.pending_config_reload_op.take() {
            self.apply_reaction(op.resolve(&outcome).into_reaction());
        }
        if !quiet {
            self.post_config_reload_outcome(&outcome);
        }
        // This surface owns the reload here, so a client that asked for it
        // hears how it ended.
        let told = ConfigReloadOutcome::Applied {
            notes: self.note_config_adopted(&before).into_iter().collect(),
        };
        self.engine.finish_config_reload_operations(&told);
    }

    /// The engine adopted a reloaded config its own apply could not finish: the view
    /// takes it, a reload's swap runs against `before`, and it answers as failed.
    fn apply_config_adopted(
        &mut self,
        before: &Config,
        github: dux_core::engine::GithubIntegration,
        error: String,
    ) {
        // The reload's apply never ran, so a follow-up it was asked for to
        // build the project list is owed again by the next reload.
        self.project_list_reload = crate::app::ProjectListReload::NotAsked;
        let adopted = self.engine.config.clone();
        // The failure is the message, so the theme's own warning is left to
        // the next reload.
        let _ = self.take_reload_view_state(&adopted);
        self.run_config_swap_effects(before, github);
        self.note_config_adopted(before);
        let outcome = TuiConfigReloadOutcome::ApplyFailed(error.clone());
        if let Some(op) = self.pending_config_reload_op.take() {
            self.apply_reaction(op.resolve(&outcome).into_reaction());
        }
        self.post_config_reload_outcome(&outcome);
        self.engine
            .finish_config_reload_operations(&ConfigReloadOutcome::ApplyFailed(error));
    }

    /// Hand a new config's `[server]` section to the background server; returns the
    /// restart-needed warning it raised, so a client that asked for the reload hears it.
    fn note_config_adopted(&mut self, before: &Config) -> Option<String> {
        if let Some(companion) = self.companion.as_mut() {
            companion.note_config_applied(&self.engine.config);
        }
        // The listener's bind settings and the server log's are both read when a
        // serve starts, so a running one cannot adopt either.
        let mut owed: Vec<String> = Vec::new();
        let mut changed =
            dux_core::config::server_bind_setting_names(&before.server, &self.engine.config.server);
        changed.extend(dux_core::config::server_log_file_setting_names(
            &before.server,
            &self.engine.config.server,
        ));
        if !changed.is_empty() {
            let serving = if self.background_server_is_serving() {
                BackgroundServing::Serving
            } else {
                BackgroundServing::Idle
            };
            owed.push(server_restart_warning(serving, &changed));
        }
        owed.extend(dux_core::control_socket::moved_warning(
            &before.server,
            &self.engine.config.server,
        ));
        if owed.is_empty() {
            return None;
        }
        let warning = owed.join(" ");
        self.set_pinned_warning(warning.clone());
        Some(warning)
    }

    /// Answer the reload on the worker lane, so browsers told to refetch learn
    /// whether the config took; a validation failure never reached one.
    fn post_config_reload_outcome(&mut self, outcome: &TuiConfigReloadOutcome) {
        let status = match outcome {
            TuiConfigReloadOutcome::Applied => dux_core::config_reload_status::applied(),
            TuiConfigReloadOutcome::ApplyFailed(error) => {
                dux_core::config_reload_status::adopted_but_apply_failed(error)
            }
            TuiConfigReloadOutcome::ValidationFailed => return,
        };
        self.engine.post_status(status);
    }

    fn apply_open_config_reload_failed_modal(&mut self, message: String) {
        // The reload ended without applying, so a follow-up it was asked for to
        // build the project list is owed again by the next reload.
        self.project_list_reload = crate::app::ProjectListReload::NotAsked;
        self.engine
            .finish_config_reload_operations(&ConfigReloadOutcome::Refused(message.clone()));
        self.open_config_reload_failed_modal(message);
        if let Some(op) = self.pending_config_reload_op.take() {
            self.apply_reaction(
                op.resolve(&TuiConfigReloadOutcome::ValidationFailed)
                    .into_reaction(),
            );
        } else {
            self.set_error("Config reload failed. Review the modal before retrying.");
        }
    }

    fn apply_server_flip_preflight(
        &mut self,
        result: Result<(Vec<std::net::TcpListener>, Vec<String>), String>,
        warning: Option<String>,
        startup: dux_core::serve_log::StartupNotes,
    ) {
        self.serving.flip_preflight_pending = false;
        match result {
            Ok((listeners, urls)) => {
                self.apply_server_flip_preflight_success(listeners, urls, warning, startup);
            }
            Err(error) => {
                if let Some(op) = self.pending_server_flip_op.take() {
                    self.apply_reaction(
                        op.resolve(&TuiServerFlipOutcome::Failed(error))
                            .into_reaction(),
                    );
                }
            }
        }
    }

    fn apply_server_flip_preflight_success(
        &mut self,
        listeners: Vec<std::net::TcpListener>,
        urls: Vec<String>,
        warning: Option<String>,
        startup: dux_core::serve_log::StartupNotes,
    ) {
        let url_list = urls.join(", ");
        if let Some(warning) = warning {
            if let Some(op) = self.pending_server_flip_op.take() {
                self.apply_reaction(
                    op.resolve(&TuiServerFlipOutcome::Warned(format!(
                        "{warning} Starting the web server on {url_list}. Your agents keep running."
                    )))
                    .into_reaction(),
                );
            }
        } else if let Some(op) = &self.pending_server_flip_op {
            let progress = op.progress(format!(
                "Starting the web server on {url_list}. Your agents keep running."
            ));
            self.apply_reaction(EventReaction::Status(progress));
        }
        self.pending_server_flip = Some(super::PendingServerFlip {
            listeners,
            urls,
            startup,
        });
    }

    fn apply_browser_entries(&mut self, dir: &Path, entries: Result<Vec<BrowserEntry>, String>) {
        let mut failure = None;
        if let PromptState::BrowseProjects {
            current_dir,
            entries: current_entries,
            loading,
            selected,
            ..
        } = &mut self.prompt
            && current_dir.as_path() == dir
        {
            *loading = false;
            *selected = 0;
            match entries {
                Ok(entries) => *current_entries = entries,
                Err(why) => {
                    current_entries.clear();
                    failure = Some(why);
                }
            }
        }
        if let Some(why) = failure {
            self.set_error(why);
        }
    }

    fn apply_worktree_remove_succeeded(
        &mut self,
        session_id: &str,
        branches: dux_core::engine::RemovedBranches,
    ) {
        let op = self.pending_delete_ops.remove(session_id);
        if self.engine.sessions.iter().any(|s| s.id == session_id) {
            let cleanup = self.finish_delete_session(
                session_id,
                WorktreeRemoval::Performed {
                    branches: branches.clone(),
                },
                DeleteReport::Quiet,
            );
            if let Err(error) = cleanup {
                // The delete's own busy is dismissed first, so it does not
                // outlive the failure; the failure is the line that stays.
                if let Some(op) = op {
                    self.apply_reaction(
                        op.resolve(&TuiDeleteOutcome::SucceededGone {
                            our_busy_still_showing: false,
                        })
                        .into_reaction(),
                    );
                }
                self.set_error(format!(
                    "Worktree removed but session cleanup failed: {error:#}"
                ));
            } else if let Some(op) = op {
                self.apply_reaction(
                    op.resolve(&TuiDeleteOutcome::SucceededPresent { branches })
                        .into_reaction(),
                );
            }
            return;
        }
        if let Some(op) = op {
            let our_busy_still_showing = self
                .status
                .anon_busy_matches(op.pending_status().message.as_str());
            self.apply_reaction(
                op.resolve(&TuiDeleteOutcome::SucceededGone {
                    our_busy_still_showing,
                })
                .into_reaction(),
            );
        }
    }

    fn apply_worktree_remove_failed(
        &mut self,
        session_id: &str,
        message: dux_core::status_text::StatusText,
    ) {
        let session_present = self.engine.sessions.iter().any(|s| s.id == session_id);
        if let Some(op) = self.pending_delete_ops.remove(session_id) {
            let outcome = if session_present {
                TuiDeleteOutcome::FailedNamed { message }
            } else {
                TuiDeleteOutcome::FailedBare { message }
            };
            self.apply_reaction(op.resolve(&outcome).into_reaction());
        }
    }

    /// The view state this surface keeps for an agent the web layer's delete
    /// removed, which no event on this surface reports.
    fn forget_agent_the_companion_deleted(&mut self, session_id: &str) {
        if self.engine.sessions.iter().any(|s| s.id == session_id) {
            return;
        }
        self.clear_companion_terminals_for_session(session_id);
        self.clear_focused_tab_for_session(session_id);
        self.rebuild_left_items();
    }

    fn apply_begin_delete_session_view(&mut self, view: BeginDeleteSessionView) {
        let BeginDeleteSessionView {
            session_id,
            outcome,
            asked_by: _,
            scope: _,
        } = view;
        match outcome {
            BeginDeleteSessionOutcome::AlreadyInFlight => {
                self.set_error(
                    "Deletion already in progress for this agent. Wait for it to finish.",
                );
            }
            BeginDeleteSessionOutcome::TabLaunching => {
                self.set_error("A tab is still launching for this agent. Try again in a moment.");
            }
            BeginDeleteSessionOutcome::NotFound => {}
            BeginDeleteSessionOutcome::Refused { message } => self.set_error(message),
            BeginDeleteSessionOutcome::Checking { busy } => {
                self.apply_reaction(EventReaction::Status(busy));
            }
            BeginDeleteSessionOutcome::AsyncStarted { busy_message } => {
                let removal = WorktreeRemoval::Performed {
                    branches: dux_core::engine::RemovedBranches::Deleted(
                        dux_core::git::RemoveResult::default(),
                    ),
                };
                // Built while the agent is still here, so a final can name it.
                let op = self.build_delete_status_op(&session_id, busy_message.to_string());
                let cleanup = self.finish_delete_session(&session_id, removal, DeleteReport::Quiet);
                // The worktree removal is running either way, so its busy is
                // shown and its op kept: the final will say how the delete ended.
                let pending = self.engine.begin_status_op(&op);
                self.apply_reaction(EventReaction::Status(pending));
                self.engine.note_delete_final_key(&session_id, op.id());
                self.pending_delete_ops.insert(session_id, op);
                if let Err(error) = cleanup {
                    self.set_error(format!(
                        "Could not remove the agent from dux's records: {error:#}. Its worktree \
                         is still being removed, and dux reports how the delete ended when that \
                         finishes."
                    ));
                }
            }
            BeginDeleteSessionOutcome::Inline { removal } => {
                if let Err(error) =
                    self.finish_delete_session(&session_id, removal, DeleteReport::Announce)
                {
                    self.set_error(format!("{error:#}"));
                }
            }
        }
    }

    fn apply_finish_delete_session_view(&mut self, view: FinishDeleteSessionView) {
        self.apply_finish_delete_session_outcome(
            &view.session_id,
            view.outcome,
            &view.removal,
            if view.update_status {
                DeleteReport::Announce
            } else {
                DeleteReport::Quiet
            },
        );
    }

    fn apply_startup_logs_arrived(
        &mut self,
        scope_label: dux_core::prose::Prose,
        listing: dux_core::startup::StartupCommandLogListing,
    ) {
        self.input_target = InputTarget::None;
        self.terminal_selection = None;
        self.startup_log_selection = None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.startup_log_viewer = None;
        // Logs asked for from a project's action list land over it, and
        // closing them steps back to it.
        let return_to = match std::mem::replace(&mut self.prompt, PromptState::None) {
            PromptState::ProjectActions(list) => Some(Box::new(list)),
            _ => None,
        };
        self.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to,
            scope_label,
            entries: listing.entries,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content: listing.content,
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
    }

    fn apply_dispatch_agent_launch_view(&mut self, view: DispatchAgentLaunchView) {
        if let Some(status) = view.status {
            self.apply_reaction(EventReaction::Status(status));
        }
    }

    fn apply_delete_terminal_view(&mut self, view: &DeleteTerminalView) {
        let shown = self.active_terminal_id.as_deref() == Some(view.terminal_id.as_str());
        self.rebuild_left_items();
        if shown {
            // Whatever was typing into it stops with it: keys never carry over
            // to the neighbour or the agent the view lands on.
            if self.input_target == InputTarget::Terminal {
                self.input_target = InputTarget::None;
            }
            if self.fullscreen_overlay == FullscreenOverlay::Terminal {
                self.fullscreen_overlay = FullscreenOverlay::None;
            }
            self.land_beside_a_closed_terminal(&view.terminal_id);
        }
    }

    fn apply_project_worktrees_arrived(
        &mut self,
        project_id: &str,
        result: Result<Vec<ProjectWorktreeEntry>, String>,
        status_op_id: Option<String>,
    ) {
        let outcome = if let PromptState::PickProjectWorktree(prompt) = &mut self.prompt
            && prompt.project.id == project_id
        {
            prompt.loading = false;
            match result {
                Ok(entries) => {
                    prompt.selected = selectable_project_worktree_indices(&entries)
                        .into_iter()
                        .next();
                    prompt.entries = entries;
                    prompt.error = None;
                    WorktreesFinalOutcome::Loaded
                }
                Err(error) => {
                    prompt.entries.clear();
                    prompt.selected = None;
                    prompt.error = Some(error.clone());
                    WorktreesFinalOutcome::Failed(error)
                }
            }
        } else {
            WorktreesFinalOutcome::Dismissed
        };
        self.resolve_worktree_listing_op(status_op_id, &outcome);
    }

    fn apply_manageable_worktrees_arrived(
        &mut self,
        project_id: &str,
        result: Result<Vec<dux_core::worktree_manager::ManagedWorktree>, String>,
        others: Vec<ProjectWorktreeEntry>,
        leftovers: Vec<dux_core::leftover_folders::LeftoverFolder>,
        status_op_id: Option<String>,
    ) {
        let mut note = None;
        let outcome = if let PromptState::ManageWorktrees(prompt) = &mut self.prompt
            && prompt.project.id == project_id
        {
            prompt.loading = false;
            match result {
                Ok(entries) => {
                    prompt.selected = manager_selectable_rows(&entries, &others, &leftovers)
                        .into_iter()
                        .next();
                    prompt.entries = entries;
                    prompt.others = others;
                    prompt.leftovers = leftovers;
                    prompt.error = None;
                    WorktreesFinalOutcome::Loaded
                }
                Err(error) => {
                    prompt.entries.clear();
                    prompt.others.clear();
                    prompt.leftovers.clear();
                    prompt.selected = None;
                    prompt.error = Some(error.clone());
                    WorktreesFinalOutcome::Failed(error)
                }
            }
        } else {
            if let Ok(entries) = result {
                note = self.refresh_open_leftover_prompt(project_id, entries, others, leftovers);
            }
            WorktreesFinalOutcome::Dismissed
        };
        self.resolve_worktree_listing_op(status_op_id, &outcome);
        if let Some(note) = note {
            self.set_info(note);
        }
    }

    fn resolve_worktree_listing_op(
        &mut self,
        status_op_id: Option<String>,
        outcome: &WorktreesFinalOutcome,
    ) {
        if let Some(id) = status_op_id
            && let Some(op) = self.pending_worktree_ops.remove(&id)
        {
            self.apply_reaction(op.resolve(outcome).into_reaction());
        }
    }

    fn apply_open_new_agent_prompt_for_pr(&mut self, pr: &dux_core::worker::ResolvedPullRequest) {
        let request = CreateAgentRequest::PullRequest {
            project: pr.project.clone(),
            host: pr.host.clone(),
            owner_repo: pr.owner_repo.clone(),
            number: pr.number,
            title: pr.title.clone(),
            state: pr.state.clone(),
            // The head branch keeps its exact bytes; the seed drops the bidi
            // controls that would redraw the dialog around it.
            head_branch: pr.head_ref_name.clone(),
            custom_name: Some(dux_core::bidi::strip_bidi_controls(&pr.head_ref_name)),
            use_existing_branch: false,
            review_copy: ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        };
        self.open_name_new_agent_prompt(request);
        self.set_info(format!(
            "Resolved PR #{}: {}. Confirm or edit the branch name.",
            pr.number, pr.title
        ));
    }

    fn apply_resource_stats(&mut self, stats: Vec<ResourceStats>, window: CpuWindow) {
        if let PromptState::ResourceMonitor {
            rows,
            selected_row,
            expanded,
            last_refresh,
            cpu_window,
            ..
        } = &mut self.prompt
        {
            *rows = stats;
            *last_refresh = Instant::now();
            *cpu_window = window;
            let max_row = build_visual_rows(rows, expanded).len().saturating_sub(1);
            if *selected_row > max_row {
                *selected_row = max_row;
            }
        }
    }

    /// Resolve a stashed project-persistence [`HandlerStatusOp`] against
    /// [`PersistFinalOutcome`]; `false` when no op matches, so the caller falls back.
    fn resolve_persist_op(
        &mut self,
        status_op_id: Option<&str>,
        outcome: &PersistFinalOutcome,
    ) -> bool {
        let Some(id) = status_op_id else {
            return false;
        };
        let Some(op) = self.pending_persist_ops.remove(id) else {
            return false;
        };
        let resolved = op.resolve(outcome);
        self.apply_reaction(resolved.into_reaction());
        true
    }

    fn apply_project_persistence_failure(
        &mut self,
        action: ProjectPersistenceAction,
        error: &str,
        status_op_id: Option<&str>,
    ) {
        if self.resolve_persist_op(
            status_op_id,
            &PersistFinalOutcome::DbFailed(error.to_string()),
        ) {
            return;
        }
        self.set_error(project_persistence_failure_message(action, error));
    }

    fn apply_added_project(
        &mut self,
        status_message: impl Into<dux_core::status_text::StatusText>,
    ) {
        self.rebuild_left_items();
        self.reload_changed_files();
        // Add already saves config inline with database rollback; saving here would write twice.
        self.set_info(status_message);
    }

    fn apply_project_removal(
        &mut self,
        change: ProjectChange<'_>,
        status_op_id: Option<&str>,
        config_error_prefix: impl Into<dux_core::status_text::StatusText>,
        success_message: dux_core::status_text::StatusText,
    ) {
        self.rebuild_left_items();
        self.ensure_selectable_left_item();
        self.reload_changed_files();
        self.save_runtime_projects_and_finish_status(
            change,
            status_op_id,
            config_error_prefix,
            success_message,
        );
    }

    fn apply_default_provider_update(
        &mut self,
        change: ProjectChange<'_>,
        project_name: &str,
        provider: Option<ProviderKind>,
        global_default: &ProviderKind,
        status_op_id: Option<&str>,
    ) {
        self.rebuild_left_items();
        let success_message = if let Some(provider) = provider {
            dux_core::status_text![
                "Project provider for ",
                q(project_name),
                format!(
                    " changed to {}. Future agents in this project will use it; existing agents keep their current provider.",
                    provider.as_str(),
                )
            ]
        } else {
            dux_core::status_text![
                q(project_name),
                format!(
                    " now inherits the global default provider ({}). Future agents in this project will use it; existing agents keep their current provider.",
                    global_default.as_str(),
                )
            ]
        };
        self.save_runtime_projects_and_finish_status(
            change,
            status_op_id,
            dux_core::status_text![
                "Provider preference saved to the database for ",
                q(project_name),
                ", but config.toml could not be updated"
            ],
            success_message,
        );
    }

    fn apply_auto_reopen_update(
        &mut self,
        change: ProjectChange<'_>,
        project_name: &str,
        auto_reopen_agents: Option<bool>,
        status_op_id: Option<&str>,
    ) {
        let enabled = auto_reopen_agents.unwrap_or(true);
        self.save_runtime_projects_and_finish_status(
            change,
            status_op_id,
            dux_core::status_text![
                "Auto-reopen preference saved to the database for ",
                q(project_name),
                ", but config.toml could not be updated"
            ],
            dux_core::status_text![
                format!(
                    "Startup auto-reopen {} for project ",
                    if enabled { "enabled" } else { "disabled" },
                ),
                q(project_name),
                "."
            ],
        );
    }

    fn apply_startup_command_update(
        &mut self,
        change: ProjectChange<'_>,
        project_name: &str,
        startup_command: Option<String>,
        status_op_id: Option<&str>,
    ) {
        let success_message = match startup_command {
            Some(command) => dux_core::status_text![
                "Startup command for project ",
                q(project_name),
                format!(" set to: {command}")
            ],
            None => {
                dux_core::status_text!["Startup command cleared for project ", q(project_name), "."]
            }
        };
        self.save_runtime_projects_and_finish_status(
            change,
            status_op_id,
            dux_core::status_text![
                "Startup command saved to the database for ",
                q(project_name),
                ", but config.toml could not be updated"
            ],
            success_message,
        );
    }

    fn apply_env_update(
        &mut self,
        change: ProjectChange<'_>,
        project_name: &str,
        changes: &std::collections::BTreeMap<String, Option<String>>,
        status_op_id: Option<&str>,
    ) {
        let success_message = super::render::project_env_saved_message(changes, project_name);
        self.save_runtime_projects_and_finish_status(
            change,
            status_op_id,
            dux_core::status_text![
                "Environment variables saved to the database for ",
                q(project_name),
                ", but config.toml could not be updated"
            ],
            success_message,
        );
    }

    fn save_runtime_projects_and_finish_status(
        &mut self,
        change: ProjectChange<'_>,
        status_op_id: Option<&str>,
        config_error_prefix: impl Into<dux_core::status_text::StatusText>,
        success_message: dux_core::status_text::StatusText,
    ) {
        let config_error_prefix = config_error_prefix.into();
        let before = self.engine.config.projects.clone();
        self.update_config_projects_from_runtime();
        match self
            .engine
            .save_project_change_waited(before, change, "the project change")
        {
            ProjectSave::Saved => {
                if !self.resolve_persist_op(status_op_id, &PersistFinalOutcome::Saved) {
                    self.set_info(success_message);
                }
            }
            ProjectSave::NotSaved(error) => {
                if !self.resolve_persist_op(
                    status_op_id,
                    &PersistFinalOutcome::ConfigWriteFailed(error.clone()),
                ) {
                    self.set_error(dux_core::status_text![
                        config_error_prefix,
                        format!(": {error}")
                    ]);
                }
            }
            // The save's own busy takes over from the operation's, which ends quietly.
            ProjectSave::StillWriting(busy) => {
                self.resolve_persist_op(status_op_id, &PersistFinalOutcome::StillWriting);
                self.apply_reaction(EventReaction::Status(busy));
            }
        }
    }

    pub(crate) fn apply_project_persistence_outcome(&mut self, outcome: ProjectPersistenceOutcome) {
        let ProjectPersistenceOutcome {
            action,
            view,
            status_op_id,
        } = outcome;

        match view {
            ProjectPersistenceView::PersistenceFailed { error } => {
                self.apply_project_persistence_failure(action, &error, status_op_id.as_deref());
            }
            ProjectPersistenceView::Added {
                project_id: _,
                status_message,
            } => {
                self.apply_added_project(status_message);
            }
            ProjectPersistenceView::Removed { project_name } => {
                self.apply_project_removal(
                    ProjectChange::of(&action),
                    status_op_id.as_deref(),
                    "Project was removed from the database, but config.toml could not be updated",
                    dux_core::status_text!["Removed project ", q(&project_name), " from app"],
                );
            }
            ProjectPersistenceView::Deleted { project_name } => {
                self.apply_project_removal(
                    ProjectChange::of(&action),
                    status_op_id.as_deref(),
                    "Project was deleted from the database, but config.toml could not be updated",
                    dux_core::status_text![
                        "Deleted project ",
                        q(&project_name),
                        " and all its agents"
                    ],
                );
            }
            ProjectPersistenceView::DefaultProviderUpdated {
                project_name,
                provider,
                global_default,
            } => {
                self.apply_default_provider_update(
                    ProjectChange::of(&action),
                    &project_name,
                    provider,
                    &global_default,
                    status_op_id.as_deref(),
                );
            }
            ProjectPersistenceView::AutoReopenUpdated {
                project_name,
                auto_reopen_agents,
            } => {
                self.apply_auto_reopen_update(
                    ProjectChange::of(&action),
                    &project_name,
                    auto_reopen_agents,
                    status_op_id.as_deref(),
                );
            }
            ProjectPersistenceView::StartupCommandUpdated {
                project_name,
                startup_command,
            } => {
                self.apply_startup_command_update(
                    ProjectChange::of(&action),
                    &project_name,
                    startup_command,
                    status_op_id.as_deref(),
                );
            }
            ProjectPersistenceView::EnvUpdated {
                project_name,
                changes,
            } => {
                self.apply_env_update(
                    ProjectChange::of(&action),
                    &project_name,
                    &changes,
                    status_op_id.as_deref(),
                );
            }
        }
    }

    /// Whether this surface started the launch that just became ready, spending
    /// the marks that said so, and claiming the pty it produced when it did.
    fn note_launch_origin(&mut self, outcome: &AgentLaunchReadyOutcome) -> bool {
        // This arm runs on both surfaces, so a child this surface started is
        // recognised by an id or the create flag, and only a real child is claimed.
        let armed = self.tui_launched_ptys.remove(&outcome.tab_id);
        let created_here = matches!(
            &outcome.view,
            AgentLaunchReadyView::CreateCommitted { .. }
                | AgentLaunchReadyView::CreatePersistFailed { .. }
        ) && std::mem::take(&mut self.notes.create_agent_started_here);
        if created_here {
            self.pull_request_create = None;
            self.standalone_create = None;
        }
        // A fallback is the engine relaunching a tab whose resume failed, so it
        // was started here only when the launch it falls back from was.
        let fell_back_from_here =
            matches!(&outcome.view, AgentLaunchReadyView::ResumeFallback { .. })
                && self.tui_fallback_tabs.remove(&outcome.tab_id);
        let started_here = armed || created_here || fell_back_from_here;
        if started_here
            && self
                .engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(&outcome.tab_id))
        {
            self.tui_fallback_tabs.insert(outcome.tab_id.clone());
        } else {
            self.tui_fallback_tabs.remove(&outcome.tab_id);
        }
        // A launch a browser started moves nothing here: the cursor stays on its
        // row, because drawing the browser's agent would refuse its own delete.
        if started_here
            && self
                .engine
                .providers
                .contains_key(TabIdRef::new(&outcome.tab_id))
        {
            self.claim_launched_pty(&outcome.tab_id);
        }
        started_here
    }

    pub(super) fn apply_agent_launch_ready_view(&mut self, outcome: AgentLaunchReadyOutcome) {
        self.pty_sizes
            .insert(outcome.tab_id.clone(), outcome.pty_size);
        let started_here = self.note_launch_origin(&outcome);
        let view = if outcome.wants_fullscreen {
            LaunchView::Fullscreen
        } else {
            LaunchView::Minimized
        };
        // The engine's `detach_conflicting_worktree_session` already cleared every
        // runtime map for the detached agent's tabs; no follow-up clear is needed.
        match outcome.view {
            AgentLaunchReadyView::CreateCommitted { .. } if !started_here => {
                self.rebuild_left_items();
            }
            AgentLaunchReadyView::CreateCommitted {
                status_message: _,
                startup_result_error: _,
            } => {
                self.rebuild_left_items();
                self.selected_left = self
                    .left_items()
                    .iter()
                    .position(|item| matches!(item, LeftItem::Session(index) if self.engine.sessions.get(*index).map(|candidate| candidate.id.as_str()) == Some(outcome.session.id.as_str())))
                    .unwrap_or(0);
                self.reload_changed_files();
                self.show_agent_surface();
                // A launched agent lands focused-but-minimized (Center focused,
                // typeable); only a fullscreen-seeking launch lands fullscreen.
                self.land_completed_launch(view);
                // The create's keyed final is resolved engine-side and arrives as
                // a sibling `Status` in the same `Multi`; this arm keeps the rest.
            }
            AgentLaunchReadyView::SessionMissing => {
                // The session vanished between dispatch and launch. Resolve any open
                // reconnect busy, then retire the launch spinner still on the line.
                if let Some(op) = self.pending_reconnect_ops.remove(&outcome.session.id) {
                    self.apply_reaction(
                        op.resolve(&dux_core::engine::LaunchOutcome::Missing)
                            .into_reaction(),
                    );
                }
                self.status.retire_newest_busy();
            }
            AgentLaunchReadyView::Reconnect { status_message } => {
                // Only a launch started here lands here, and only a landing
                // earns the note about where it landed.
                let status_message = if started_here {
                    self.show_agent_surface();
                    // Land minimized unless the launch sought
                    // fullscreen (see CreateCommitted above).
                    self.land_completed_launch(view);
                    self.launch_completion_message(&status_message.to_string(), view)
                } else {
                    status_message.to_string()
                };
                // Resolve the keyed reconnect op so its success replaces exactly its
                // busy; an extra-tab launch has no op and falls back to info.
                self.resolve_reconnect_op_or(
                    &outcome.tab_id,
                    &dux_core::engine::LaunchOutcome::Ready {
                        status_message: status_message.into(),
                        quiet_on: outcome.status_quiet,
                    },
                );
                // The engine flipped the session Active while launching it, so the
                // flat list re-partitions and the agent leaves the Inactive tail.
                self.rebuild_left_items();
                if started_here {
                    self.reselect_left_session(&outcome.session.id);
                }
            }
            AgentLaunchReadyView::ResumeFallback {
                session_id,
                status_message,
            } => {
                // Lands only where this surface started the launch and that tab is
                // the pane on screen: not a diff, not another tab of the agent.
                let landed_here =
                    started_here && self.shows_agent_tab(&session_id, &outcome.tab_id);
                let status_message = if landed_here {
                    self.show_agent_surface();
                    // The fallback relaunch is engine-initiated, so it lands minimized;
                    // the note is appended only when the landing happened.
                    self.land_completed_launch(view);
                    self.launch_completion_message(&status_message.to_string(), view)
                } else {
                    status_message.to_string()
                };
                self.resolve_reconnect_op_or(
                    &session_id,
                    &dux_core::engine::LaunchOutcome::Ready {
                        status_message: status_message.into(),
                        quiet_on: outcome.status_quiet,
                    },
                );
                // Same re-partition as Reconnect: the resumed agent is Active now.
                self.rebuild_left_items();
            }
            // The create op's keyed error final is resolved ENGINE-SIDE and
            // arrives as a sibling `Status` in the same `Multi`.
            AgentLaunchReadyView::CreatePersistFailed { .. }
            | AgentLaunchReadyView::StartupAutoReopen => {}
        }
    }

    /// Whether the centre pane on screen is tab `tab_id` of agent `session_id`.
    fn shows_agent_tab(&self, session_id: &str, tab_id: &str) -> bool {
        self.focused_surface() == SessionSurface::Agent
            && matches!(self.center_mode, CenterMode::Agent)
            && matches!(
                self.fullscreen_overlay,
                FullscreenOverlay::None | FullscreenOverlay::Agent
            )
            && self.selected_session().map(|selected| selected.id.as_str()) == Some(session_id)
            && self.focused_tab_id(session_id) == tab_id
    }

    /// Drop the claims on fallbacks that can no longer come: a tab whose resume
    /// is no longer eligible and that has no fallback launch in flight.
    fn retire_spent_fallback_claims(&mut self) {
        let engine = &self.engine;
        self.tui_fallback_tabs.retain(|tab_id| {
            engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(tab_id))
                || engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    tab_id.clone(),
                )))
        });
    }

    fn apply_agent_launch_failed_view(&mut self, outcome: AgentLaunchFailedOutcome) {
        match outcome {
            AgentLaunchFailedOutcome::Reconnect {
                session_id,
                agent_label,
                message,
            } => {
                // Resolve the keyed reconnect op so its error replaces exactly its
                // busy; with no op stashed, fall back to an anonymous error.
                self.resolve_reconnect_op_or(
                    &session_id,
                    &dux_core::engine::LaunchOutcome::ReconnectFailed {
                        branch_name: agent_label,
                        message,
                    },
                );
            }
            AgentLaunchFailedOutcome::ForceReconnect {
                session_id,
                agent_label,
                message,
            } => {
                self.resolve_reconnect_op_or(
                    &session_id,
                    &dux_core::engine::LaunchOutcome::ForceReconnectFailed {
                        branch_name: agent_label,
                        message,
                    },
                );
            }
            AgentLaunchFailedOutcome::StartupAutoReopen {
                agent_label,
                message,
                ..
            } => {
                self.set_status_text(
                    StatusTone::Warning,
                    dux_core::status_text![
                        "Couldn't auto-reopen agent ",
                        q(&agent_label),
                        ": ",
                        message
                    ],
                );
            }
            AgentLaunchFailedOutcome::Tab {
                agent_label,
                message,
                ..
            } => {
                // A tab launch failed (fresh create or dormant relaunch): surface
                // the real error. The engine already removed a failed create's row.
                self.set_status_text(
                    StatusTone::Warning,
                    dux_core::status_text![
                        "Tab launch failed for ",
                        q(&agent_label),
                        ": ",
                        message
                    ],
                );
            }
            // The create op's keyed error final is resolved ENGINE-SIDE and
            // arrives as a sibling `Status` in the same `Multi`.
            AgentLaunchFailedOutcome::Create { .. }
            // The engine logged it and marked the agent Detached; nothing for the
            // view.
            | AgentLaunchFailedOutcome::ResumeFallback
            // Ghost-tab launch failure: the row was already closed by the user,
            // so there is nothing to warn about.
            | AgentLaunchFailedOutcome::Silent => {}
        }
    }

    /// Resolve a stashed reconnect [`HandlerStatusOp`] against `outcome`, replacing
    /// its keyed busy; with no op, `launch_outcome_final` supplies the same final.
    fn resolve_reconnect_op_or(
        &mut self,
        session_id: &str,
        outcome: &dux_core::engine::LaunchOutcome,
    ) {
        if let Some(op) = self.pending_reconnect_ops.remove(session_id) {
            self.apply_reaction(op.resolve(outcome).into_reaction());
            return;
        }
        // No op stashed: apply the same final anonymously, from the single
        // wording source, `launch_outcome_final`.
        match dux_core::engine::launch_outcome_final(outcome) {
            // An extra tab has no op under its id, so its final takes this path;
            // it honours the surface flag or a quieted launch would still print.
            dux_core::engine::Final::Message { quiet_on, .. } if quiet_on.tui => {
                self.status.retire_newest_busy();
            }
            dux_core::engine::Final::Message {
                tone,
                text,
                segments,
                ..
            } => {
                self.set_status_text(
                    tone,
                    dux_core::status_text::StatusText::from_parts(text, segments),
                );
            }
            // Nothing to say, so the only job is taking the spinner down: an empty
            // unkeyed message would leave a keyed spinner up until the timeout.
            dux_core::engine::Final::Clear => {
                self.status.retire_newest_busy();
            }
        }
    }
}

fn project_persistence_failure_message(
    action: ProjectPersistenceAction,
    error: &str,
) -> dux_core::status_text::StatusText {
    match action {
        ProjectPersistenceAction::Add { project, .. } => dux_core::status_text![
            "Could not save project ",
            q(&project.name),
            format!(" to the database: {error}")
        ],
        ProjectPersistenceAction::Remove { project_name, .. } => dux_core::status_text![
            "Could not remove project ",
            q(&project_name),
            format!(" from the database: {error}")
        ],
        ProjectPersistenceAction::Delete { project_name, .. } => dux_core::status_text![
            "Could not finish deleting project ",
            q(&project_name),
            format!(" from the database: {error}")
        ],
        ProjectPersistenceAction::UpdateDefaultProvider { project_name, .. } => {
            dux_core::status_text![
                "Could not save the provider change for project ",
                q(&project_name),
                format!(": {error}")
            ]
        }
        ProjectPersistenceAction::UpdateAutoReopen { project_name, .. } => {
            dux_core::status_text![
                "Could not save the auto-reopen change for project ",
                q(&project_name),
                format!(": {error}")
            ]
        }
        ProjectPersistenceAction::UpdateStartupCommand { project_name, .. } => {
            dux_core::status_text![
                "Could not save the startup command for project ",
                q(&project_name),
                format!(": {error}")
            ]
        }
        ProjectPersistenceAction::ChangeEnv { project_name, .. } => dux_core::status_text![
            "Could not save environment variables for project ",
            q(&project_name),
            format!(": {error}")
        ],
    }
}

fn session_owner_id(pty: &PrunedPty) -> Option<&str> {
    match pty.owner.as_ref().map(TerminalOwner::as_ref) {
        Some(TerminalOwnerRef::Session(session_id)) => Some(session_id),
        Some(TerminalOwnerRef::Project(_) | TerminalOwnerRef::Standalone) | None => None,
    }
}

/// Whether a pruned PTY is the agent-level exit of `session_id`: the tab holding
/// the slot, or the tab that held it before this sweep and took the last process.
fn is_agent_exit_prune(
    engine: &Engine,
    pty: &PrunedPty,
    session_id: &str,
    slot_before_prune: Option<&str>,
) -> bool {
    if pty.kind != PrunedPtyKind::Agent || session_owner_id(pty) != Some(session_id) {
        return false;
    }
    engine.is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(&pty.id))
        || (pty.agent_detached && slot_before_prune == Some(pty.id.as_str()))
}

/// What adding a project with an initial commit did to its folder first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RepoSetup {
    /// The folder was already a repository.
    Existing,
    /// A repository was initialized.
    Initialized,
    /// A repository was initialized and a starter .gitignore seeded.
    InitializedWithGitignore,
}

fn initial_commit_project_status(
    display_name: &str,
    repo: RepoSetup,
) -> dux_core::status_text::StatusText {
    match repo {
        RepoSetup::InitializedWithGitignore => dux_core::status_text![
            "Initialized a git repository, seeded a starter .gitignore, created an initial commit, and added project ",
            q(display_name),
            " to workspace."
        ],
        RepoSetup::Initialized => dux_core::status_text![
            "Initialized a git repository, created an initial commit, and added project ",
            q(display_name),
            " to workspace."
        ],
        RepoSetup::Existing => dux_core::status_text![
            "Created an initial commit and added project ",
            q(display_name),
            " to workspace."
        ],
    }
}

/// The status line for one pruned agent PTY. A refused resume is its own sentence
/// from `dux_core`; the remedy adds a fresh start, since the relaunch key resumes.
fn pruned_agent_exit_message(
    pty: &PrunedPty,
    reconnect_key: &str,
) -> dux_core::status_text::StatusText {
    // quote-ok: a key label, which is not a listed kind of name.
    let remedy = format!(
        "Press \"{reconnect_key}\" to try again, or run force-reconnect-agent from the palette \
         to start a fresh session; the full output is in the agent's pane."
    );
    if let Some(warning) = pty.refused_resume_excerpt.as_deref().and_then(|excerpt| {
        dux_core::tab_verdict::refused_resume_warning(&pty.label, excerpt, &remedy)
    }) {
        return warning;
    }
    agent_exit_status_message(
        pty.exit_success,
        if pty.is_minimal {
            ExitScreen::Minimal
        } else {
            ExitScreen::Full
        },
        &pty.output_excerpt,
        pty.read_error.as_deref(),
        reconnect_key,
    )
    .into()
}

/// How much an exited agent left on its screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitScreen {
    /// Little enough to quote in the status line.
    Minimal,
    /// A full screen, which the pane itself shows.
    Full,
}

/// The ordinary exit status line for a pruned agent PTY. `read_error` is the one
/// fact no other field carries, and without it dux's kill reads as an exit.
fn agent_exit_status_message(
    exit_success: Option<bool>,
    screen: ExitScreen,
    excerpt: &str,
    read_error: Option<&str>,
    reconnect_key: &str,
) -> String {
    const MAX_EXIT_OUTPUT_CHARS: usize = 120;

    let output = excerpt
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // What the provider left on screen, when there is a short enough run of it
    // to be worth quoting. Built once so the read-error message can carry it too.
    let output_clause = if screen == ExitScreen::Minimal && !output.is_empty() {
        let output = truncate_status_output(&output, MAX_EXIT_OUTPUT_CHARS);
        let more = if output.truncated {
            " Full output was written to the logs."
        } else {
            ""
        };
        format!(" Output: {}.{more}", output.text)
    } else {
        String::new()
    };

    if let Some(error) = read_error {
        // quote-ok: a key label, which is not a listed kind of name.
        return format!(
            "Agent CLI process was killed after a terminal read error, so its exit status is \
             unknown: {error}.{output_clause} Press \"{reconnect_key}\" to relaunch."
        );
    }

    if output_clause.is_empty() {
        // quote-ok: a key label, which is not a listed kind of name.
        return format!("Agent CLI process has exited. Press \"{reconnect_key}\" to relaunch.");
    }
    let outcome = match exit_success {
        Some(false) => "exited with an error",
        Some(true) | None => "exited",
    };
    // quote-ok: a key label, which is not a listed kind of name.
    format!("Agent CLI process {outcome}.{output_clause} Press \"{reconnect_key}\" to relaunch.")
}

struct TruncatedStatusOutput {
    text: String,
    truncated: bool,
}

fn truncate_status_output(text: &str, max_chars: usize) -> TruncatedStatusOutput {
    let mut chars = text.chars();
    let mut truncated = false;
    let mut output = String::new();
    for _ in 0..max_chars {
        let Some(ch) = chars.next() else {
            return TruncatedStatusOutput {
                text: output,
                truncated,
            };
        };
        output.push(ch);
    }
    if chars.next().is_some() {
        truncated = true;
        output.push('…');
    }
    TruncatedStatusOutput {
        text: output,
        truncated,
    }
}

/// The warning for a reloaded `[server]` change that only a restart applies,
/// naming the changed `settings`.
pub(crate) fn server_restart_warning(serving: BackgroundServing, settings: &[&str]) -> String {
    let named = settings.join(", ");
    if serving == BackgroundServing::Serving {
        format!(
            "Server settings changed in config ({named}), but a listener that is already bound \
         cannot adopt them. Stop the background server and start it again to apply them."
        )
    } else {
        format!(
            "Server settings changed in config ({named}). Nothing is serving right now, so they \
         apply the next time a server starts."
        )
    }
}

/// Reads what the project checkout is on before the New Agent prompt opens; `defaults`
/// says whether that create pulls first, which decides the copy warning.
pub(crate) fn run_create_agent_branch_inspection_job(
    project: Project,
    worker_tx: &Sender<WorkerEvent>,
    status_op_id: Option<String>,
    defaults: &dux_core::config::Defaults,
) {
    let repo_path = PathBuf::from(&project.path);
    let result = git::current_branch_opt(&repo_path)
        .map_err(|err| {
            dux_core::status_text![
                "Couldn't inspect the current branch for project ",
                q(project.name),
                ": ",
                dux_core::status_text::StatusText::from_error_chain(&err),
            ]
        })
        .and_then(|maybe_branch| {
            // On a detached HEAD, `maybe_branch` is None; pass None so
            // `leading_branch_for_project` falls back to the remote default or "main".
            let cur = maybe_branch.as_deref();
            let leading_branch = project
                .leading_branch
                .clone()
                .unwrap_or_else(|| leading_branch_for_project(&repo_path, cur));
            if !git::local_branch_exists(&repo_path, &leading_branch) {
                return Err(dux_core::status_text![
                    "Cannot create agent for ",
                    q(project.name),
                    ": leading branch ",
                    q(leading_branch),
                    " no longer exists locally. Restore that branch or re-add the project.",
                ]);
            }
            Ok(CreateAgentBranchInspection {
                current_branch: maybe_branch.unwrap_or_default(),
                copy_start_warning: defaults
                    .pull_before_creating_agent_by_default
                    .then(|| dux_core::agent_job::copy_start_warning(&repo_path, &leading_branch))
                    .flatten(),
                leading_branch,
            })
        });
    let _ = worker_tx.send(WorkerEvent::CreateAgentBranchInspected {
        project,
        result,
        status_op_id,
    });
}

/// How saving a project's detected base ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaseSaved {
    /// The base is in the session database.
    Saved,
    /// The project is no longer stored, so nothing was written.
    ProjectGone,
}

/// Write `base` as the base of project `project_id`, and nothing else, so a
/// removal or reorder made meanwhile is not undone. Blocking: run it on a worker.
fn save_project_base(
    db_path: &std::path::Path,
    project_id: &str,
    base: &str,
) -> Result<BaseSaved, String> {
    let store = crate::storage::SessionStore::open_live(db_path).map_err(|e| format!("{e:#}"))?;
    let stored = store.load_projects().map_err(|e| format!("{e:#}"))?;
    if !stored.iter().any(|project| project.id == project_id) {
        return Ok(BaseSaved::ProjectGone);
    }
    store
        .update_project_leading_branch(project_id, base)
        .map(|()| BaseSaved::Saved)
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {

    /// What a test writes to `server.auth.disable_no_auth_warning`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum NoAuthWarning {
        /// `true`: the warning is dismissed.
        Dismissed,
        /// `false`: it shows again.
        Shown,
    }
    use std::sync::mpsc;

    use chrono::Utc;
    use tempfile::tempdir;

    use super::*;
    use crate::app::test_support::*;
    use crate::app::{BrowsePurpose, NameNewAgentFocus, TermGridPos, TerminalSelection};
    use crate::config::DuxPaths;
    use crate::model::{AgentSession, ProjectBranchStatus, SessionStatus};
    use crate::pty::PtyClient;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use dux_core::agent_job::CreateJobRegistries;
    use dux_core::engine::InFlightKey;
    use dux_core::ids::TabId;
    use dux_core::process_sessions::SpawnGate;
    use dux_core::term_identity::TerminalIdentity;
    use dux_core::worker::AgentLaunchRequest;
    use dux_core::worker::ResolvedPullRequest;
    use std::collections::BTreeMap;

    fn inspected_project(path: &Path, leading_branch: Option<&str>) -> Project {
        Project {
            id: "p1".to_string(),
            name: "shop".to_string(),
            path: path.to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("claude"),
            leading_branch: leading_branch.map(str::to_string),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: String::new(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        }
    }

    fn inspection_error(project: Project) -> dux_core::status_text::StatusText {
        let (tx, rx) = mpsc::channel();
        run_create_agent_branch_inspection_job(
            project,
            &tx,
            None,
            &dux_core::config::Defaults::default(),
        );
        match rx.recv().expect("the job reports") {
            WorkerEvent::CreateAgentBranchInspected {
                result: Err(error), ..
            } => error,
            other => panic!("expected a failed inspection, got {other:?}"),
        }
    }

    /// A branch git cannot read because the repository asks for a long
    /// extension git does not know: git's words reach the status tidied and cut.
    #[test]
    fn a_branch_git_cannot_read_is_told_tidied_and_cut() {
        let dir = tempdir().expect("tempdir");
        let extension = "y".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS * 2);
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "core.repositoryformatversion", "1"],
            vec!["config", &format!("extensions.{extension}"), "true"],
        ] {
            let out = dux_core::test_git::fixture_git()
                .args(&args)
                .current_dir(dir.path())
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {args:?}");
        }

        let error = inspection_error(inspected_project(dir.path(), None));

        let text = error.message();
        assert!(!text.contains("fatal:"), "{text}");
        assert!(text.ends_with("(the full output is in dux.log)"), "{text}");
        assert!(
            error
                .uncut()
                .is_some_and(|whole| whole.plain().contains(&extension)),
            "the record keeps the whole: {text}"
        );
    }

    #[test]
    fn a_branch_that_cannot_be_inspected_names_the_project_as_a_chip() {
        let dir = tempdir().expect("tempdir");
        let error = inspection_error(inspected_project(&dir.path().join("missing"), None));

        assert!(
            error
                .message()
                .starts_with("Couldn't inspect the current branch for project \"shop\": "),
            "{:?}",
            error.message()
        );
        assert_eq!(chips_of(&error), ["shop"]);
    }

    /// The inspection before the prompt carries the core's warning for a diverged project
    /// with uncommitted changes, read from the last fetch, and none when creates do not pull.
    #[test]
    fn the_inspection_carries_the_local_start_warning_of_a_diverged_project() {
        let dir = tempdir().expect("tempdir");
        let origin = tempdir().expect("origin");
        let git = |args: &[&str]| {
            let ok = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?}");
        };
        let commit = |message: &str| {
            git(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                message,
            ]);
        };
        let remote = origin.path().to_string_lossy().into_owned();
        dux_core::test_git::fixture_git()
            .args(["init", "-q", "--bare", "-b", "main", &remote])
            .status()
            .expect("git init --bare");
        git(&["init", "-q", "-b", "main"]);
        commit("shared");
        git(&["remote", "add", "origin", &remote]);
        git(&["push", "-q", "origin", "main"]);
        commit("origin's");
        git(&["push", "-q", "origin", "main"]);
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        commit("local");
        std::fs::write(dir.path().join("mine.txt"), "uncommitted\n").expect("write");

        let inspect = |pull: bool| {
            let (tx, rx) = mpsc::channel();
            let defaults = dux_core::config::Defaults {
                pull_before_creating_agent_by_default: pull,
                ..dux_core::config::Defaults::default()
            };
            run_create_agent_branch_inspection_job(
                inspected_project(dir.path(), Some("main")),
                &tx,
                None,
                &defaults,
            );
            match rx.recv().expect("the job reports") {
                WorkerEvent::CreateAgentBranchInspected {
                    result: Ok(inspection),
                    ..
                } => inspection,
                other => panic!("expected an inspection, got {other:?}"),
            }
        };

        let warning = inspect(true)
            .copy_start_warning
            .expect("a diverged project with a change warns")
            .plain();
        assert!(
            warning.starts_with("The agent will start from the local \"main\", behind origin"),
            "{warning}"
        );
        assert_eq!(inspect(false).copy_start_warning, None);
    }

    #[test]
    fn a_vanished_leading_branch_names_the_project_and_the_branch_as_chips() {
        let dir = tempdir().expect("tempdir");
        dux_core::test_git::fixture_git()
            .args(["init", "-q", "-b", "main"])
            .current_dir(dir.path())
            .output()
            .expect("git init");
        let error = inspection_error(inspected_project(dir.path(), Some("gone")));

        assert_eq!(
            error.message(),
            "Cannot create agent for \"shop\": leading branch \"gone\" no longer exists locally. \
             Restore that branch or re-add the project."
        );
        assert_eq!(chips_of(&error), ["shop", "gone"]);
    }

    /// An agent detaching is a fact about the workspace: a browser is
    /// always told, so this surface must speak for an unselected agent too.
    #[test]
    fn an_agent_that_detaches_while_another_is_selected_still_says_so() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let pty = PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: "other-slot".to_string(),
            owner: Some(dux_core::model::TerminalOwner::Session(
                "session-other".to_string(),
            )),
            agent_detached: true,
            label: "docs-pass".to_string(),
            tab_closed: false,
            exit_success: Some(false),
            is_minimal: false,
            output_excerpt: String::new(),
            read_error: None,
            refused_resume_excerpt: None,
            closed_tab: None,
        };

        app.apply_unselected_agent_exits(std::slice::from_ref(&pty), None);

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(tone, dux_core::statusline::StatusTone::Warning);
        assert_eq!(message, "Agent \"docs-pass\" exited.");
        assert!(
            status_chip_names(&app).contains(&"docs-pass".to_string()),
            "the agent must be a chip: {}",
            app.status.text()
        );

        // The selected agent's own richer line already said it, so the sweep
        // stays quiet rather than saying it a second time.
        let mut selected =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        selected.apply_unselected_agent_exits(std::slice::from_ref(&pty), Some("other-slot"));
        assert!(selected.status.most_recent_tui().is_none());
    }

    /// The web announces a reload before the drainer has applied it, so the
    /// apply's answer has to travel the lane both surfaces drain, on the key
    /// that premature sentence was raised under.
    #[test]
    fn a_failed_config_apply_answers_on_the_lane_both_surfaces_drain() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());

        app.post_config_reload_outcome(&TuiConfigReloadOutcome::ApplyFailed(
            "right_width_pct out of range".to_string(),
        ));

        let event = app.engine.worker_rx.try_recv().expect("a posted status");
        let WorkerEvent::PollerStatus(status) = event else {
            panic!("the apply outcome rides the poller-status lane");
        };
        assert_eq!(
            status.key.as_deref(),
            Some(dux_core::wire::status_keys::CONFIG_RELOAD)
        );
        assert_eq!(status.tone, dux_core::statusline::StatusTone::Error);
        assert!(status.message.contains("right_width_pct out of range"));

        // A validation failure never reached a browser, so it owes the lane
        // nothing and keeps this surface's own modal-and-error path.
        app.post_config_reload_outcome(&TuiConfigReloadOutcome::ValidationFailed);
        assert!(app.engine.worker_rx.try_recv().is_err());
    }

    /// The next reload's answer, held so a test can act before it lands.
    fn next_reload_read(app: &App) -> WorkerEvent {
        loop {
            let event = app
                .engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the reload ends");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                return event;
            }
        }
    }

    /// Land `read`, and every reload that follows it, on this surface, as
    /// the run loop drains them, and answer what they posted on the
    /// config-reload key, the lane both surfaces show.
    fn land_reloads(app: &mut App, read: WorkerEvent) -> Vec<String> {
        let mut messages = Vec::new();
        let mut next = Some(read);
        loop {
            let event = match next.take() {
                Some(event) => event,
                None if app.engine.reloading => app
                    .engine
                    .worker_rx
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .expect("the follow-up reload ends"),
                None => match app.engine.worker_rx.try_recv() {
                    Ok(event) => event,
                    Err(_) => return messages,
                },
            };
            match event {
                WorkerEvent::ConfigReloadReady(_) => {
                    let reaction = app.engine.process_worker_event(event);
                    app.apply_reaction(reaction);
                }
                WorkerEvent::PollerStatus(status)
                    if status.key.as_deref()
                        == Some(dux_core::wire::status_keys::CONFIG_RELOAD) =>
                {
                    messages.push(status.message);
                }
                _ => {}
            }
        }
    }

    /// A reload somebody asks for: the palette's and SIGUSR1's own path.
    fn ask_for_a_reload(app: &mut App) {
        app.reload_config_from_disk()
            .expect("the reload is asked for");
    }

    /// dux writes the no-password warning's dismissal (`warning`) to the file
    /// itself, as the route does, and asks for the reload it owes.
    fn dismiss_and_reload(app: &mut App, warning: NoAuthWarning) {
        let key = dux_core::config_keys::lookup("server.auth.disable_no_auth_warning").unwrap();
        dux_core::config_keys::set_plain(
            &app.engine.paths.config_path,
            &key,
            &(warning == NoAuthWarning::Dismissed).to_string(),
        )
        .expect("dux writes the file");
        app.engine
            .reload_after_own_config_write(|engine| {
                engine.apply(dux_core::engine::Command::ReloadConfig)
            })
            .expect("the reload is asked for");
    }

    const RELOADED: &str = "Configuration reloaded. New settings are active now.";

    /// A reload dux asks for after its own write to config.toml (here the
    /// no-password warning's dismissal) says nothing on either surface. A
    /// reload somebody asks for always answers, also when it waits behind,
    /// or is folded into, one of dux's own.
    #[test]
    fn a_reload_dux_asks_for_after_its_own_write_is_quiet_and_one_somebody_asks_for_answers() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let paths = app.engine.paths.clone();
        crate::config::ensure_config(&paths).expect("a config file");
        ask_for_a_reload(&mut app);
        let read = next_reload_read(&app);
        assert_eq!(land_reloads(&mut app, read), vec![RELOADED.to_string()]);

        dismiss_and_reload(&mut app, NoAuthWarning::Dismissed);
        let read = next_reload_read(&app);
        assert_eq!(land_reloads(&mut app, read), Vec::<String>::new());
        assert!(app.engine.config.server.auth.disable_no_auth_warning);

        // Two quick writes of dux's own, the second while the first one's
        // reload is still reading.
        dismiss_and_reload(&mut app, NoAuthWarning::Shown);
        let read = next_reload_read(&app);
        dismiss_and_reload(&mut app, NoAuthWarning::Dismissed);
        assert_eq!(land_reloads(&mut app, read), Vec::<String>::new());
        assert!(app.engine.config.server.auth.disable_no_auth_warning);

        // Somebody asks while dux's own reload is reading.
        dismiss_and_reload(&mut app, NoAuthWarning::Shown);
        let read = next_reload_read(&app);
        ask_for_a_reload(&mut app);
        assert_eq!(land_reloads(&mut app, read), vec![RELOADED.to_string()]);
        assert!(!app.engine.config.server.auth.disable_no_auth_warning);

        // Somebody's reload is reading when dux writes.
        ask_for_a_reload(&mut app);
        let read = next_reload_read(&app);
        dismiss_and_reload(&mut app, NoAuthWarning::Dismissed);
        assert_eq!(land_reloads(&mut app, read), vec![RELOADED.to_string()]);
        assert!(app.engine.config.server.auth.disable_no_auth_warning);

        // dux's write and somebody's request fold into one follow-up.
        dismiss_and_reload(&mut app, NoAuthWarning::Shown);
        let read = next_reload_read(&app);
        dismiss_and_reload(&mut app, NoAuthWarning::Dismissed);
        ask_for_a_reload(&mut app);
        assert_eq!(land_reloads(&mut app, read), vec![RELOADED.to_string()]);
        assert!(app.engine.config.server.auth.disable_no_auth_warning);

        // dux's own reload never starts (the config writer will not pause),
        // and a reload somebody asks for later answers.
        let writer = std::mem::replace(
            &mut app.engine.config_writer,
            dux_core::config_queue::ConfigWriteQueue::with_dead_writer(),
        );
        dismiss_and_reload(&mut app, NoAuthWarning::Shown);
        assert!(!app.engine.reloading, "the reload never started");
        app.engine.config_writer = writer;
        ask_for_a_reload(&mut app);
        let read = next_reload_read(&app);
        assert_eq!(land_reloads(&mut app, read), vec![RELOADED.to_string()]);
    }

    /// A git checkout at `path` for a project to point at.
    fn project_checkout(path: &Path) -> String {
        let status = dux_core::test_git::fixture_git()
            .args(["init", "-q", "-b", "main"])
            .arg(path)
            .status()
            .expect("git runs");
        assert!(status.success());
        path.display().to_string()
    }

    fn project_ids(app: &App) -> Vec<String> {
        app.engine.projects.iter().map(|p| p.id.clone()).collect()
    }

    /// A project is added while a reload reads the file, so the list the reload's
    /// worker built is stale when it applies. The apply keeps the list on screen
    /// and builds nothing on this thread; once the reload settles, the list is the
    /// database's merged with the file, with each project's creation date, and the
    /// database and the file hold that list.
    #[test]
    fn a_reload_whose_worker_list_went_stale_lands_the_databases_list_once_settled() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let paths = app.engine.paths.clone();
        let first = project_checkout(&paths.root.join("first"));
        let second = project_checkout(&paths.root.join("second"));
        std::fs::write(
            &paths.config_path,
            format!("[[projects]]\nid = \"p1\"\npath = \"{first}\"\nname = \"first\"\n"),
        )
        .expect("a config file");
        ask_for_a_reload(&mut app);
        let read = next_reload_read(&app);
        land_reloads(&mut app, read);
        let mut settled = project_ids(&app);
        assert!(settled.contains(&"p1".to_string()), "{settled:?}");
        settled.push("p2".to_string());

        ask_for_a_reload(&mut app);
        let read = next_reload_read(&app);
        let added = dux_core::config::ProjectConfig {
            id: "p2".to_string(),
            path: second,
            name: Some("second".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        };
        app.engine
            .session_store
            .upsert_project(&added)
            .expect("the added project's row");
        let created = app
            .engine
            .session_store
            .load_project_created_ats()
            .expect("creation dates");
        let built = crate::app::load_projects(&[added], &created, &app.engine.config);
        app.engine.projects.extend(built);
        let on_screen = project_ids(&app);

        let reaction = app.engine.process_worker_event(read);
        app.apply_reaction(reaction);
        assert_eq!(
            project_ids(&app),
            on_screen,
            "the apply kept the list on screen rather than building one"
        );
        assert!(app.engine.reloading, "a reload rebuilds the list");

        let read = next_reload_read(&app);
        land_reloads(&mut app, read);
        assert_eq!(project_ids(&app), settled);
        for project in &app.engine.projects {
            assert_eq!(
                project.created_at,
                created.get(&project.id).copied(),
                "{} keeps its creation date",
                project.id
            );
        }
        let stored: Vec<String> = app
            .engine
            .session_store
            .load_projects()
            .expect("the stored projects")
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(stored, settled);
        let file = crate::config::ensure_config(&paths).expect("the config file");
        let mut in_file: Vec<String> = file.projects.into_iter().map(|p| p.id).collect();
        in_file.sort();
        settled.sort();
        assert_eq!(in_file, settled);
    }

    fn stored_project_ids(app: &App) -> Vec<String> {
        app.engine
            .session_store
            .load_projects()
            .expect("the stored projects")
            .into_iter()
            .map(|p| p.id)
            .collect()
    }

    /// A reload is asked for while a project removal's record is being written:
    /// the reload waits for that write, and once the reload it held has run, the
    /// project is gone from the list on screen, the database and the file, and it
    /// never came back onto the list on the way.
    #[test]
    fn a_project_removed_while_its_record_is_written_stays_removed_once_the_reload_it_holds_runs() {
        let (mut app, removed) = app_with_one_project();
        let mut check = p1_never_comes_back();
        reload_while_the_record_is_written(
            &mut app,
            |app| {
                app.run_remove_project(&removed)
                    .expect("the removal is asked for");
            },
            &mut check,
        );
        assert_p1_gone_everywhere(&app);
        ask_for_a_reload(&mut app);
        settle_watching(&mut app, &mut check);
        assert_p1_gone_everywhere(&app);
    }

    /// A project removal is asked for while a reload runs: the removal waits
    /// for the reload, and once it has landed, the project is gone from the list
    /// on screen, the database and the file, and it never came back.
    #[test]
    fn a_project_removed_while_a_reload_runs_stays_removed_once_it_lands() {
        let (mut app, removed) = app_with_one_project();
        let mut check = p1_never_comes_back();
        change_while_a_reload_runs(
            &mut app,
            |app| {
                app.run_remove_project(&removed)
                    .expect("the removal is asked for");
            },
            &mut check,
        );
        assert_p1_gone_everywhere(&app);
        ask_for_a_reload(&mut app);
        settle_watching(&mut app, &mut check);
        assert_p1_gone_everywhere(&app);
    }

    /// A project is deleted, and then a reload is asked for: once the reload
    /// has landed, and after one more reload, the project is gone from the list
    /// on screen, the database and the file, and the list never showed it again.
    #[test]
    fn a_project_deleted_before_a_reload_is_asked_stays_deleted() {
        let (mut app, deleted) = app_with_one_project();
        let mut check = p1_never_comes_back();
        app.run_delete_project(&deleted)
            .expect("the deletion is asked for");
        check(&app);
        ask_for_a_reload(&mut app);
        settle_watching(&mut app, &mut check);
        assert_p1_gone_everywhere(&app);
        ask_for_a_reload(&mut app);
        settle_watching(&mut app, &mut check);
        assert_p1_gone_everywhere(&app);
    }

    /// A reload is asked for, then the project is deleted while it runs: the
    /// delete waits for the reload, and once it has landed, the project is gone
    /// from the list on screen, the database and the file, and it stays gone
    /// after one more reload.
    #[test]
    fn a_project_deleted_while_a_reload_runs_stays_deleted() {
        let (mut app, deleted) = app_with_one_project();
        let mut check = p1_never_comes_back();
        change_while_a_reload_runs(
            &mut app,
            |app| {
                app.run_delete_project(&deleted)
                    .expect("the deletion is asked for");
            },
            &mut check,
        );
        assert_p1_gone_everywhere(&app);
        ask_for_a_reload(&mut app);
        settle_watching(&mut app, &mut check);
        assert_p1_gone_everywhere(&app);
    }

    /// An app whose list holds the project `p1`, read from config.toml by a
    /// reload that has landed.
    fn app_with_one_project() -> (App, Project) {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let paths = app.engine.paths.clone();
        let first = project_checkout(&paths.root.join("first"));
        std::fs::write(
            &paths.config_path,
            format!("[[projects]]\nid = \"p1\"\npath = \"{first}\"\nname = \"first\"\n"),
        )
        .expect("a config file");
        ask_for_a_reload(&mut app);
        let read = next_reload_read(&app);
        land_reloads(&mut app, read);
        let project = app
            .engine
            .projects
            .iter()
            .find(|project| project.id == "p1")
            .cloned()
            .expect("the project is on the list");
        (app, project)
    }

    /// Process one event the way the run loop does, then run `check`.
    fn land_watching(app: &mut App, event: WorkerEvent, check: &mut impl FnMut(&App)) {
        let reaction = app.engine.process_worker_event(event);
        app.apply_reaction(reaction);
        check(app);
    }

    /// Land every event one by one, running `check` after each, until no
    /// reload runs or waits, no record is being written, and nothing more
    /// arrives for a while.
    fn settle_watching(app: &mut App, check: &mut impl FnMut(&App)) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut quiet_since = std::time::Instant::now();
        loop {
            if let Ok(event) = app
                .engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(20))
            {
                land_watching(app, event, check);
                quiet_since = std::time::Instant::now();
            } else {
                let busy = app.engine.reloading
                    || app.engine.reload_origin.waits_for_project_writes()
                    || app.engine.reloaded_projects.is_some()
                    || !app.engine.deferred_commands.is_empty()
                    || app.engine.project_writes_in_flight > 0;
                if busy {
                    quiet_since = std::time::Instant::now();
                } else if quiet_since.elapsed() >= std::time::Duration::from_secs(1) {
                    return;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the app never settled; status: {:?}",
                app.status.text()
            );
        }
    }

    /// The event that says a project change's record reached the session
    /// database.
    fn next_record_written(app: &App) -> WorkerEvent {
        loop {
            let event = app
                .engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the change writes its record");
            if matches!(event, WorkerEvent::ProjectPersistenceCompleted { .. }) {
                return event;
            }
        }
    }

    /// Ask for a project change through `change`, ask for a reload while its
    /// record is being written, land that write, and settle, running `check`
    /// after every event. The reload waits for the write instead of running
    /// while the old list could still be saved back.
    fn reload_while_the_record_is_written(
        app: &mut App,
        change: impl FnOnce(&mut App),
        check: &mut impl FnMut(&App),
    ) {
        change(app);
        let written = next_record_written(app);
        ask_for_a_reload(app);
        assert!(
            !app.engine.reloading,
            "the reload waits for the record's write"
        );
        assert!(
            app.engine.reload_origin.waits_for_project_writes(),
            "the reload is held for the record's write"
        );
        land_watching(app, written, check);
        settle_watching(app, check);
    }

    /// Ask for a reload, ask for a project change through `change` while it
    /// runs, and settle, running `check` after every event. The change waits
    /// for the reload and runs once it has landed.
    fn change_while_a_reload_runs(
        app: &mut App,
        change: impl FnOnce(&mut App),
        check: &mut impl FnMut(&App),
    ) {
        ask_for_a_reload(app);
        let read = next_reload_read(app);
        assert!(app.engine.reloading, "the reload runs");
        change(app);
        assert!(
            !app.engine.deferred_commands.is_empty(),
            "the change waits for the reload"
        );
        land_watching(app, read, check);
        assert!(
            app.engine.deferred_commands.is_empty(),
            "the change ran once the reload landed"
        );
        settle_watching(app, check);
    }

    /// A check that fails once `p1`, gone from the list on screen, comes back.
    fn p1_never_comes_back() -> impl FnMut(&App) {
        let mut gone = false;
        move |app: &App| {
            let listed = project_ids(app).contains(&"p1".to_string());
            assert!(
                !(gone && listed),
                "the removed project came back onto the list"
            );
            gone |= !listed;
        }
    }

    fn assert_p1_gone_everywhere(app: &App) {
        let ids = project_ids(app);
        assert!(!ids.contains(&"p1".to_string()), "list: {ids:?}");
        let stored = stored_project_ids(app);
        assert!(!stored.contains(&"p1".to_string()), "database: {stored:?}");
        let file = crate::config::ensure_config(&app.engine.paths).expect("the config file");
        let in_file: Vec<String> = file.projects.into_iter().map(|p| p.id).collect();
        assert!(
            !in_file.contains(&"p1".to_string()),
            "config.toml: {in_file:?}"
        );
    }

    /// The auto-reopen setting of `p1`, as the database and config.toml hold it.
    fn stored_and_filed_auto_reopen(app: &App) -> (Option<bool>, Option<bool>) {
        let stored = app
            .engine
            .session_store
            .load_projects()
            .expect("the stored projects")
            .into_iter()
            .find(|p| p.id == "p1")
            .expect("the stored project")
            .auto_reopen_agents;
        let filed = crate::config::ensure_config(&app.engine.paths)
            .expect("the config file")
            .projects
            .into_iter()
            .find(|p| p.id == "p1")
            .expect("the filed project")
            .auto_reopen_agents;
        (stored, filed)
    }

    /// A check that fails once the status line says config.toml could not be
    /// updated.
    fn config_never_said_unwritten(app: &App) {
        let status = app.status.text();
        assert!(!status.contains("could not be updated"), "status: {status}");
    }

    /// A project setting is changed while its record is being written, with a
    /// reload asked for meanwhile: the reload waits for that write, and once it
    /// has run, the database and config.toml hold the setting, and the status
    /// line never said config.toml could not be updated.
    #[test]
    fn a_project_setting_changed_while_its_record_is_written_lands_in_the_database_and_the_file() {
        let (mut app, project) = app_with_one_project();
        reload_while_the_record_is_written(
            &mut app,
            |app| {
                app.toggle_project_auto_reopen_agents_for(&project)
                    .expect("the change is asked for");
            },
            &mut config_never_said_unwritten,
        );
        assert_eq!(
            stored_and_filed_auto_reopen(&app),
            (Some(false), Some(false))
        );
    }

    /// A project setting is changed while a reload runs: the change waits for
    /// the reload, and once it has landed, the database and config.toml hold the
    /// setting, and the status line never said config.toml could not be updated.
    #[test]
    fn a_project_setting_changed_while_a_reload_runs_lands_in_the_database_and_the_file() {
        let (mut app, project) = app_with_one_project();
        change_while_a_reload_runs(
            &mut app,
            |app| {
                app.toggle_project_auto_reopen_agents_for(&project)
                    .expect("the change is asked for");
            },
            &mut config_never_said_unwritten,
        );
        assert_eq!(
            stored_and_filed_auto_reopen(&app),
            (Some(false), Some(false))
        );
    }

    fn test_session(worktree: &Path) -> AgentSession {
        AgentSession {
            id: "session-1".to_string(),
            slot_tab_id: "session-1-slot".to_string(),
            provider: ProviderKind::from_str("custom"),
            title: None,
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "project-1".to_string(),
                    project_path: Some(worktree.to_string_lossy().to_string()),
                    source_branch: "main".to_string(),
                    branch_name: "agent-branch".to_string(),
                    initial_branch: "agent-branch".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
            ),
        }
    }

    /// A closed tab says the same sentence here as in the browser, out of the
    /// prune's own account of the close: the row is gone, so the line cannot
    /// look the tab's provider up again.
    #[test]
    fn a_closed_tab_exit_says_the_shared_sentence_on_the_status_line() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let context = PruneViewContext::capture(&app);
        let mut pty = PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: "extra".to_string(),
            owner: Some(dux_core::model::TerminalOwner::Session(
                "session-1".to_string(),
            )),
            agent_detached: false,
            label: "claude on feat".to_string(),
            tab_closed: true,
            exit_success: Some(true),
            is_minimal: false,
            output_excerpt: String::new(),
            read_error: None,
            refused_resume_excerpt: None,
            closed_tab: Some(dux_core::engine::ClosedTabExit {
                provider: "claude".to_string(),
                agent_label: "feat".to_string(),
                slot_provider: "codex".to_string(),
                tabs_remaining: 1,
                conversation_left: None,
            }),
        };

        app.apply_pruned_agent_tabs(std::slice::from_ref(&pty), &context);

        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            message,
            "Tab (claude) of agent \"feat\" exited cleanly and was closed; the pane now shows its \
             codex tab."
        );

        // A prune with no account of the close (an orphan PTY, whose session
        // nothing can name) says nothing rather than half a sentence.
        let mut fresh =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        pty.closed_tab = None;
        fresh.apply_pruned_agent_tabs(std::slice::from_ref(&pty), &context);
        assert!(
            fresh.status.most_recent_tui().is_none(),
            "an unattributable close names no tab and no agent"
        );
    }

    /// A promoted-away tab no longer holds the slot, so the notice that the
    /// agent is down has to follow the detachment rather than the pointer.
    #[test]
    fn a_detaching_tab_exit_is_the_agents_exit_whether_or_not_it_still_holds_the_slot() {
        let app = crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let exit = |id: &str, agent_detached: bool| PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: id.to_string(),
            owner: Some(dux_core::model::TerminalOwner::Session(
                "session-1".to_string(),
            )),
            agent_detached,
            label: "agent".to_string(),
            tab_closed: true,
            exit_success: Some(true),
            is_minimal: false,
            output_excerpt: String::new(),
            read_error: None,
            refused_resume_excerpt: None,
            closed_tab: None,
        };

        let held_the_slot = Some("promoted-away");

        assert!(
            is_agent_exit_prune(
                &app.engine,
                &exit("promoted-away", true),
                "session-1",
                held_the_slot
            ),
            "the slot tab whose exit took the agent's last live process is the agent's exit"
        );
        assert!(
            !is_agent_exit_prune(
                &app.engine,
                &exit("promoted-away", false),
                "session-1",
                held_the_slot
            ),
            "a tab exiting while a sibling runs is a tab exit, not the agent's"
        );
        assert!(
            !is_agent_exit_prune(
                &app.engine,
                &exit("extra", true),
                "session-1",
                held_the_slot
            ),
            "an extra tab keeps its own dormant surface even when it detaches the agent"
        );
        assert!(
            is_agent_exit_prune(
                &app.engine,
                &exit("session-1-slot", false),
                "session-1",
                held_the_slot
            ),
            "the tab still holding the slot is the agent's own pane"
        );
    }

    #[test]
    fn persistence_failure_without_pending_status_uses_action_specific_message() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());

        app.apply_project_persistence_outcome(ProjectPersistenceOutcome {
            action: ProjectPersistenceAction::ChangeEnv {
                project_id: "project-1".to_string(),
                project_name: "demo".to_string(),
                changes: std::collections::BTreeMap::new(),
            },
            view: ProjectPersistenceView::PersistenceFailed {
                error: "database unavailable".to_string(),
            },
            status_op_id: None,
        });

        assert_eq!(
            app.status.message(),
            "Could not save environment variables for project \"demo\": database unavailable"
        );
    }

    /// Shared scaffolding for the focused-extra-tab exit tests: an extra tab
    /// of the selected session whose CLI exits with `code`, with the user
    /// interactive + fullscreen ON that tab, ticked through `drain_events`.
    fn drain_focused_extra_tab_exit(code: &str) -> crate::app::App {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session_id = app
            .selected_session()
            .expect("test_app selects a session")
            .id
            .clone();
        app.engine.agent_tabs.insert(
            TabId::new("tab-x"),
            crate::model::AgentTab {
                id: "tab-x".to_string(),
                session_id: session_id.clone(),
                provider: ProviderKind::from_str("claude"),
                sort_order: 1,
                created_at: Utc::now(),
            },
        );
        let client = crate::pty::PtyClient::spawn(
            "sh",
            &["-c".to_string(), format!("echo hi; exit {code}")],
            Path::new("."),
            10,
            40,
            100,
        )
        .expect("spawn pty");
        app.engine.providers.insert(TabId::new("tab-x"), client);
        // The exit these tests are about is a deliberate one, and `sh -c` is over
        // in milliseconds: without the input stamp the rapid-exit rule reads it as
        // a provider that never came up, which keeps the row for a reason that has
        // nothing to do with what is under test here.
        app.engine.note_pty_input("tab-x");
        app.focused_tabs.insert(session_id, "tab-x".to_string());
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.terminal_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos { row: 0, col: 1 },
            dragging: true,
            origin: app.snapshot_selection_origin(),
            part: crate::app::CenterPart::Main,
        });
        app.raw_input_parser
            .feed_sequences(crate::raw_input::BRACKET_PASTE_START);
        app.raw_paste.in_bracket = true;
        app.raw_input_buf = b"pending".to_vec();

        // Wait for END OF INPUT *and* a reaped exit status, then let a single
        // drain_events observe it. See `wait_for_pty_eof`: a PTY missing either
        // fact is deliberately held back by REAPED_DRAIN_GRACE, so breaking out
        // on one of them alone makes this assertion flake. The status arm
        // matters most here: without it the clean exit below is pruned as
        // `exit_success: None` and the tab row survives.
        crate::app::test_support::wait_for_pty_eof(&mut app, "tab-x");
        app.drain_events();
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new("tab-x")),
            "the exited tab should have been pruned"
        );
        app
    }

    fn assert_agent_input_cleared(app: &crate::app::App) {
        assert_eq!(app.input_target, InputTarget::None);
        assert!(app.terminal_selection.is_none());
        assert!(!app.raw_paste.in_bracket);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(!app.raw_input_parser.in_bracket_paste());
    }

    /// The TUI exit-prune teardown must clear EVERY runtime map keyed by the
    /// exited tab via the single-source `clear_tab_runtime`, not a
    /// hand-enumerated subset. A subset that drops providers, pins, activity and
    /// input still leaks `needs_attention`, `pty_progress`, and `agent_viewed`;
    /// on a long-running session that is one stranded entry per exited tab, and
    /// a stale attention or progress flag can resurface on a recycled id.
    #[test]
    fn exit_prune_clears_the_attention_progress_and_viewed_maps() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app
            .selected_session()
            .expect("test_app selects a session")
            .clone();
        let session_id = session.id.clone();
        // A clean-exiting session-slot provider, keyed by the tab id the
        // session's pointer names. That id is NOT the session id: keying these
        // maps on the session id would exercise the extra-tab branch and prove
        // nothing about the slot.
        let slot_tab_id = session.slot_tab_id().as_str().to_string();
        assert_ne!(slot_tab_id, session_id);
        assert!(app.engine.is_slot_tab(&session, session.slot_tab_id()));
        let client = crate::pty::PtyClient::spawn(
            "sh",
            &["-c".to_string(), "exit 0".to_string()],
            Path::new("."),
            10,
            40,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab_id.clone()), client);
        // Seed the three runtime maps the teardown must clear.
        app.engine
            .needs_attention
            .insert(TabId::new(slot_tab_id.clone()));
        app.engine.pty_progress.insert(
            TabId::new(slot_tab_id.clone()),
            dux_core::pty::ProgressReport {
                working: true,
                at: std::time::Instant::now(),
            },
        );
        app.engine
            .agent_viewed
            .insert(TabId::new(slot_tab_id.clone()), std::time::Instant::now());

        // END OF INPUT *and* a reaped status: with either one missing the prune
        // is deliberately deferred inside REAPED_DRAIN_GRACE and one drain would
        // see nothing. See `wait_for_pty_eof`.
        crate::app::test_support::wait_for_pty_eof(&mut app, &slot_tab_id);
        app.drain_events();

        assert!(
            !app.engine
                .providers
                .contains_key(TabIdRef::new(&slot_tab_id)),
            "pruned"
        );
        assert!(
            !app.engine
                .needs_attention
                .contains(TabIdRef::new(&slot_tab_id)),
            "needs_attention must be cleared on exit prune"
        );
        assert!(
            !app.engine
                .pty_progress
                .contains_key(TabIdRef::new(&slot_tab_id)),
            "pty_progress must be cleared on exit prune"
        );
        assert!(
            !app.engine
                .agent_viewed
                .contains_key(TabIdRef::new(&slot_tab_id)),
            "agent_viewed must be cleared on exit prune"
        );
        // The SLOT branch of the teardown is the one that ran: an agent whose
        // slot provider exited is detached, which an extra tab's exit never does.
        assert_eq!(
            app.engine.sessions[0].status,
            dux_core::model::SessionStatus::Detached,
            "the exit must have been handled as the agent's slot tab exiting"
        );
    }

    /// A CLEAN exit (code 0) of the focused extra tab closes the tab itself:
    /// the user deliberately ended that conversation (e.g. /exit), so the row
    /// is deleted and, with no live sibling left, the pane minimizes and
    /// focus lands in the list, exactly like a single agent's clean exit.
    #[test]
    fn focused_extra_tab_clean_exit_closes_the_tab_and_minimizes() {
        let app = drain_focused_extra_tab_exit("0");
        assert!(
            !app.engine.agent_tabs.contains_key(TabIdRef::new("tab-x")),
            "a clean exit must close the tab (delete its row)"
        );
        assert_agent_input_cleared(&app);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the pane minimizes like a single agent's clean exit"
        );
        assert_eq!(
            app.focus,
            FocusPane::Left,
            "with no live sibling the user lands back in the list"
        );
    }

    /// A CRASH (non-zero exit) of the focused extra tab keeps the tab: the
    /// dormant relaunch screen is the crash-diagnosis surface, so the row
    /// survives and the fullscreen overlay stays up, but interactive input
    /// still drops immediately so every escape hatch works.
    #[test]
    fn focused_extra_tab_crash_keeps_the_dormant_tab() {
        let app = drain_focused_extra_tab_exit("3");
        assert!(
            app.engine.agent_tabs.contains_key(TabIdRef::new("tab-x")),
            "a crash must keep the tab row for diagnosis/relaunch"
        );
        assert_agent_input_cleared(&app);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::Agent,
            "the fullscreen dormant-tab (relaunch) screen stays up"
        );
    }

    #[test]
    fn create_failure_disarms_the_tui_origin_before_the_event_is_processed() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.notes.create_agent_started_here = true;
        app.engine
            .worker_tx
            .send(WorkerEvent::CreateAgentFailed {
                status_op_id: "missing-op".to_string(),
                attempted_name: None,
                message: "creation failed".to_string().into(),
            })
            .expect("send create failure");

        app.drain_events();

        assert!(!app.notes.create_agent_started_here);
    }

    /// `EventReaction::ClearStatus` (the `Final::Clear` outcome of a `StatusOp`)
    /// must remove the keyed entry with no replacement.
    #[test]
    fn clear_status_reaction_dismisses_the_keyed_entry() {
        use crate::statusline::StatusTone;
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.status.set(
            std::time::Instant::now(),
            Some("push:/a".to_string()),
            StatusTone::Busy,
            "Pushing\u{2026}",
        );
        app.apply_reaction(dux_core::engine::EventReaction::ClearStatus(
            "push:/a".into(),
        ));
        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|s| s.key.as_deref() != Some("push:/a")),
            "ClearStatus must remove the keyed entry"
        );
    }

    #[test]
    fn nested_multi_reactions_apply_status_leaves_in_order() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());

        app.apply_reaction(EventReaction::Multi(vec![
            EventReaction::Status(StatusUpdate::info("first")),
            EventReaction::Multi(vec![EventReaction::Status(StatusUpdate::warning("last"))]),
        ]));

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(tone, StatusTone::Warning);
        assert_eq!(message, "last");
    }

    /// A status quiet on the terminal UI never reaches the line, while one
    /// quiet on the web alone still does: the two surfaces decide separately.
    #[test]
    fn the_status_line_honours_the_terminal_half_of_the_quiet_flag() {
        use dux_core::statusline::QuietSurfaces;
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::info("withheld here").quiet_on(QuietSurfaces::TUI),
        ));
        assert!(
            app.status.most_recent_tui().is_none(),
            "a status quiet on the terminal UI must not take the line"
        );

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::info("the web quiets this one").quiet_on(QuietSurfaces::WEB),
        ));
        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            message, "the web quiets this one",
            "quieting the web must not quiet the terminal UI"
        );
    }

    /// Withholding the sentence must not strand the spinner it was the answer
    /// to: a quieted KEYED final still retires its busy.
    #[test]
    fn a_quiet_keyed_final_still_retires_its_busy() {
        use crate::statusline::StatusTone;
        use dux_core::statusline::QuietSurfaces;
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.status.set(
            std::time::Instant::now(),
            Some("launch:/a".to_string()),
            StatusTone::Busy,
            "Launching...",
        );

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::keyed("launch:/a", StatusTone::Info, "launched")
                .quiet_on(QuietSurfaces::BOTH),
        ));

        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|s| s.key.as_deref() != Some("launch:/a")),
            "a quiet keyed final must take its spinner down"
        );
        assert!(app.status.most_recent_tui().is_none());
    }

    /// Only an info may be withheld. A warning reports something the screen
    /// cannot be standing in for, so the flag does not apply to it.
    #[test]
    fn a_warning_marked_quiet_still_takes_the_line() {
        use crate::statusline::StatusTone;
        use dux_core::statusline::QuietSurfaces;
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::warning("git is failing").quiet_on(QuietSurfaces::BOTH),
        ));

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(tone, StatusTone::Warning);
        assert_eq!(message, "git is failing");
    }

    /// A sticky busy waits for the user and refuses to be retired, so a quiet
    /// final against one is shown rather than withheld: a spinner nothing
    /// retires is worse than a line nobody needed.
    #[test]
    fn a_quiet_final_that_cannot_retire_its_busy_is_shown_instead() {
        use crate::statusline::StatusTone;
        use dux_core::statusline::QuietSurfaces;
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.status.set_scoped(
            std::time::Instant::now(),
            Some("launch:/a".to_string()),
            StatusTone::Busy,
            "Launching...",
            dux_core::statusline::StatusScope::All,
            dux_core::statusline::Stickiness::Sticky,
        );

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::keyed("launch:/a", StatusTone::Info, "launched")
                .quiet_on(QuietSurfaces::BOTH),
        ));

        let (_, message) = app
            .status
            .most_recent_tui()
            .expect("the final must be shown rather than strand the spinner");
        assert_eq!(message, "launched");
    }

    /// A status the engine minted for one web connection is not this surface's
    /// to show: the terminal's line stays empty, while a status for everyone
    /// still takes it.
    #[test]
    fn a_status_scoped_to_one_web_connection_stays_off_the_terminal_status_line() {
        use dux_core::statusline::StatusScope;

        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let (companion, _recorded) = crate::app::background_server::tests::FakeCompanion::serving();
        app.companion = Some(companion);

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::keyed(
                "web:add-project",
                StatusTone::Warning,
                "a browser's own news",
            )
            .with_scope(StatusScope::Connection("web-7".to_string())),
        ));

        assert!(
            app.status.is_empty(),
            "a browser's own status must not reach this line, got {:?}",
            app.status.most_recent_tui()
        );

        app.apply_reaction(EventReaction::Status(StatusUpdate::info(
            "news for everyone",
        )));
        assert_eq!(app.status.text(), "news for everyone");
    }

    /// A final meant for one web connection still ends the reservation held
    /// under its key, while staying off the terminal's status line.
    #[test]
    fn a_connection_scoped_final_ends_the_reservation_under_its_key() {
        use dux_core::attachments::{Life, Policy, Scope, Target, TargetKind};
        use dux_core::statusline::StatusScope;

        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let target = Target {
            kind: TargetKind::Terminal,
            id: "term-reserved".to_string(),
            agent: None,
        };
        let mut scope = Scope::default();
        scope.ptys.insert(target.id.clone());
        app.engine
            .attachments
            .reserve(
                scope,
                &Policy::default(),
                Life::Key {
                    key: "web:delete-terminal".to_string(),
                    until: Instant::now() + std::time::Duration::from_secs(600),
                },
                Instant::now(),
            )
            .expect("nobody is in the way");
        assert!(
            app.engine
                .attachments
                .attach("web-7", target.clone(), None, None)
                .is_err(),
            "test premise: the reservation refuses an attach"
        );

        app.apply_reaction(EventReaction::Status(
            StatusUpdate::keyed(
                "web:delete-terminal",
                StatusTone::Info,
                "the browser's terminal is closed",
            )
            .with_scope(StatusScope::Connection("web-7".to_string())),
        ));

        assert!(
            app.status.is_empty(),
            "the browser's own final stays off this line, got {:?}",
            app.status.most_recent_tui()
        );
        assert!(
            app.engine
                .attachments
                .attach("web-7", target, None, None)
                .is_ok(),
            "the final under the key ends the reservation"
        );
    }

    /// A folder that could not be listed is said, not shown as an empty folder.
    #[test]
    fn a_listing_that_failed_leaves_loading_and_says_why() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        app.prompt = PromptState::BrowseProjects {
            purpose: BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: true,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.apply_reaction(EventReaction::BrowserEntriesArrived {
            dir: root,
            entries: Err("dux could not list ~/code: it broke.".to_string()),
        });

        assert!(matches!(
            &app.prompt,
            PromptState::BrowseProjects { loading: false, .. }
        ));
        assert_eq!(app.status.tone(), StatusTone::Error);
        assert_eq!(app.status.message(), "dux could not list ~/code: it broke.");
    }

    #[test]
    fn browser_entries_update_only_the_matching_open_directory() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let entry = BrowserEntry {
            path: root.join("child"),
            label: "child/".to_string(),
            is_git_repo: false,
            is_parent: false,
        };
        app.prompt = PromptState::BrowseProjects {
            purpose: BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: true,
            selected: 7,
            filter: TextInput::new(),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.apply_reaction(EventReaction::BrowserEntriesArrived {
            dir: root.join("stale"),
            entries: Ok(vec![entry.clone()]),
        });
        match &app.prompt {
            PromptState::BrowseProjects {
                entries,
                loading,
                selected,
                ..
            } => {
                assert!(entries.is_empty());
                assert!(*loading);
                assert_eq!(*selected, 7);
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.apply_reaction(EventReaction::BrowserEntriesArrived {
            dir: root,
            entries: Ok(vec![entry]),
        });
        match &app.prompt {
            PromptState::BrowseProjects {
                entries,
                loading,
                selected,
                ..
            } => {
                assert_eq!(entries.len(), 1);
                assert!(!loading);
                assert_eq!(*selected, 0);
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
    }

    /// The create launch final (success / startup-error / persist-fail / launch-
    /// fail) is now resolved ENGINE-SIDE against the shared `pending_create_ops`
    /// op and arrives as a sibling keyed `Status` in the same `Multi` as the launch
    /// View; the TUI's `CreateCommitted` view arm only does the non-status work
    /// (rebuild/select/show surface) and sets NO status. The engine-side
    /// resolution is covered in `engine::events` tests.
    #[test]
    fn create_committed_view_sets_no_status_on_the_tui() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.id.clone(),
            session,
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::CreateCommitted {
                status_message: "Created agent.".to_string().into(),
                startup_result_error: None,
            },
        });

        assert!(
            app.status.snapshot().is_empty(),
            "the create View arm must not set any status; the engine emits the keyed final",
        );
    }

    /// A completed launch this surface started lands focused-but-minimized. The
    /// Reconnect ready with `wants_fullscreen: false` must put focus on the
    /// Center pane with NO fullscreen overlay and NO interactive input
    /// target, leaving the pane typeable (the derived predicate).
    #[test]
    fn reconnect_ready_lands_focused_but_minimized_and_typeable() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();
        // A live provider under the session-slot tab id, as the completed
        // launch would have inserted engine-side.
        let client = crate::pty::PtyClient::spawn(
            "sh",
            &["-c".to_string(), "sleep 0.5".to_string()],
            Path::new("."),
            10,
            40,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(session.slot_tab_id().to_owned(), client);
        app.focus = FocusPane::Left;
        // Started here: the dispatch arms its tab.
        app.tui_launched_ptys
            .insert(session.slot_tab_id().to_string());

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.slot_tab_id().to_string(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Reconnected.".to_string().into(),
            },
        });

        assert_eq!(app.focus, FocusPane::Center, "the launch focuses Center");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "a minimized landing must not enter interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a minimized landing must not fullscreen"
        );
        assert!(
            app.center_typeable(),
            "the landed pane must be immediately typeable"
        );
    }

    /// The one exception to minimized landings: a fullscreen-seeking launch (the request's
    /// `wants_fullscreen` bit) still lands fullscreen-interactive.
    #[test]
    fn fullscreen_seeking_reconnect_ready_lands_fullscreen() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();
        app.tui_launched_ptys.insert(session.id.clone());

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.id.clone(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: true,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Reconnected.".to_string().into(),
            },
        });

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// A create is never fullscreen-seeking: the `CreateCommitted` ready of a
    /// create started here lands the fresh agent focused-but-minimized.
    #[test]
    fn create_committed_ready_lands_minimized() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();
        app.notes.create_agent_started_here = true;

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.id.clone(),
            session,
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::CreateCommitted {
                status_message: "Created agent.".to_string().into(),
                startup_result_error: None,
            },
        });

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    /// A fresh agent created here is the list's selection AND on screen, even when the
    /// cursor was on a terminal row and the agent lands at the bottom of a list
    /// taller than the pane: the list scrolls only to its selection.
    #[test]
    fn create_committed_ready_scrolls_the_new_agent_into_view() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = vec![];
        let base = app.engine.sessions[0].clone();
        app.engine.sessions.clear();
        for index in 0..20 {
            let mut session = base.clone();
            session.id = format!("s{index:02}");
            session.title = Some(format!("agent {index:02}"));
            session.status = crate::model::SessionStatus::Active;
            app.engine.sessions.push(session);
        }
        app.rebuild_left_items();
        let (terminal_id, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");
        app.rebuild_left_items();
        app.reselect_left_terminal(&terminal_id);

        let newest = app.engine.sessions[19].clone();
        app.notes.create_agent_started_here = true;
        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: newest.id.clone(),
            session: newest.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::CreateCommitted {
                status_message: "Created agent.".to_string().into(),
                startup_result_error: None,
            },
        });

        assert_eq!(
            app.selected_session().map(|s| s.id.as_str()),
            Some(newest.id.as_str())
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        assert!(
            app.mouse_layout
                .left_row_to_item
                .contains(&app.selected_left),
            "the new agent's row must be on screen; visible items {:?}, selected {}",
            app.mouse_layout.left_row_to_item,
            app.selected_left
        );
    }

    /// The engine-initiated resume-fallback relaunch is never
    /// fullscreen-seeking; when its ready arrives for the selected session,
    /// falling back from a launch started here, it lands minimized too.
    #[test]
    fn resume_fallback_ready_lands_minimized_for_the_selected_session() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        // A resuming launch of the first tab started here lands first; its
        // fallback follows.
        land_a_resume_started_here(&mut app, &slot);
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        let outcome = fallback_ready(&app, &slot);
        app.apply_agent_launch_ready_view(outcome);

        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    /// Reconnecting a dormant agent flips it Active in the engine; the view must
    /// rebuild the flat list so the agent leaves the collapsed Inactive tail and
    /// rejoins the active section (the Reconnect arm must rebuild, or a
    /// just-reactivated agent stays stranded under Inactive).
    #[test]
    fn reconnect_moves_a_reactivated_agent_out_of_the_inactive_tail() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();
        assert!(
            matches!(
                app.engine.sessions[0].status,
                crate::model::SessionStatus::Detached
            ),
            "fixture precondition: the seeded agent starts Detached",
        );
        assert!(
            app.left_items()
                .iter()
                .any(|i| matches!(i, LeftItem::InactiveToggle)),
            "a Detached agent sits under an Inactive toggle before reconnect",
        );

        // The engine marks the session Active while (re)launching it; mirror that,
        // then apply the reconnect view without rebuilding the list by hand.
        app.engine
            .mark_session_status(&session.id, crate::model::SessionStatus::Active);
        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.id.clone(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Reconnected.".to_string().into(),
            },
        });

        assert!(
            !app.left_items()
                .iter()
                .any(|i| matches!(i, LeftItem::InactiveToggle)),
            "after reconnect no dormant agents remain, so the Inactive tail is gone",
        );
        assert!(
            matches!(app.left_items().first(), Some(LeftItem::Session(0))),
            "the reactivated agent must render in the active section",
        );
    }

    /// A reconnect success must resolve the keyed reconnect op in place: the
    /// op's pending Busy entry becomes a same-key Info final carrying the exact
    /// engine-computed status message, and the op is consumed.
    #[test]
    fn reconnect_ready_resolves_the_keyed_reconnect_op() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();

        // Mirror the dispatch site: mint the op, show its pending busy, stash it.
        let op = App::build_reconnect_status_op(format!(
            "Launching agent \"{}\"...",
            session.branch_name().expect("managed test session")
        ));
        let op_key = op.id().to_string();
        app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
        app.pending_reconnect_ops.insert(session.id.clone(), op);
        app.tui_launched_ptys.insert(session.id.clone());

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.id.clone(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Reconnected.".to_string().into(),
            },
        });

        let entry = app
            .status
            .snapshot()
            .into_iter()
            .find(|s| s.key.as_deref() == Some(op_key.as_str()));
        let entry = entry.expect("the op's keyed entry must still exist, replaced in place");
        assert_eq!(entry.tone.as_str(), "info");
        // The engine's message survives verbatim at the front; the TUI appends
        // its landing note (typeable pane, named fullscreen key) because the
        // minimized landing is a TUI-only concept the shared message can't know.
        assert!(
            entry.message.starts_with("Reconnected."),
            "the engine-composed message must lead: {:?}",
            entry.message
        );
        let key = app.bindings.label_for(Action::ToggleFullscreen);
        assert!(
            entry.message.contains("type to the agent")
                && entry
                    .message
                    .contains(&format!("press {key} for fullscreen")),
            "a minimized landing must say the pane is typeable and name the \
             fullscreen toggle via the bindings: {:?}",
            entry.message
        );
        assert!(
            app.pending_reconnect_ops.is_empty(),
            "the reconnect op must be consumed on resolution",
        );
    }

    /// End to end on the reconnect path: a resumed launch's busy is shown, its
    /// ready arrives quiet on both surfaces, and the line ends up empty with the
    /// spinner retired rather than left spinning behind a withheld sentence.
    #[test]
    fn a_quiet_reconnect_ready_leaves_the_line_empty_and_the_spinner_gone() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();

        let op = App::build_reconnect_status_op("Launching agent...".to_string());
        let op_key = op.id().to_string();
        app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
        app.pending_reconnect_ops.insert(session.id.clone(), op);
        assert!(
            app.status.most_recent_tui().is_some(),
            "the busy must be on the line before the ready lands"
        );

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: session.id.clone(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::BOTH,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Resumed claude agent.".to_string().into(),
            },
        });

        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|s| s.key.as_deref() != Some(op_key.as_str())),
            "the launch spinner must be gone"
        );
        assert!(
            app.status.most_recent_tui().is_none(),
            "a quiet ready must leave the line empty"
        );
        assert!(app.pending_reconnect_ops.is_empty());
    }

    /// The same, on the extra-tab path, which has no op stashed under its id and
    /// therefore takes the anonymous fallback rather than the keyed resolve.
    #[test]
    fn a_quiet_extra_tab_ready_says_nothing_on_the_line_either() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();

        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: "tab-extra".to_string(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::BOTH,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Resumed the claude conversation in this tab."
                    .to_string()
                    .into(),
            },
        });

        assert!(
            app.status.most_recent_tui().is_none(),
            "the unkeyed fallback must honour the surface flag too"
        );
    }

    /// A reconnect FAILURE resolves the same op to a same-key Error final whose
    /// wording is byte-identical to the legacy anonymous error.
    #[test]
    fn reconnect_failed_resolves_the_keyed_reconnect_op() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();

        let op = App::build_reconnect_status_op(format!(
            "Launching agent \"{}\"...",
            session.branch_name().expect("managed test session")
        ));
        let op_key = op.id().to_string();
        app.apply_reaction(dux_core::engine::EventReaction::Status(op.pending_status()));
        app.pending_reconnect_ops.insert(session.id.clone(), op);

        app.apply_agent_launch_failed_view(AgentLaunchFailedOutcome::Reconnect {
            session_id: session.id.clone(),
            agent_label: "feat".to_string(),
            message: "nope".into(),
        });

        let entry = app
            .status
            .snapshot()
            .into_iter()
            .find(|s| s.key.as_deref() == Some(op_key.as_str()))
            .expect("the op's keyed entry must still exist, replaced in place");
        assert_eq!(entry.tone.as_str(), "error");
        assert_eq!(entry.message, "Reconnect failed for agent \"feat\": nope");
        assert!(app.pending_reconnect_ops.is_empty());
    }

    /// A standing git failure in the background poller reaches the status line.
    /// The browser raises a warning about the same repository, so the terminal
    /// UI says it too: one fact, one sentence on both screens.
    #[test]
    fn a_standing_changed_files_failure_reaches_the_status_line() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let worktree = std::path::PathBuf::from("/tmp/wt-current");
        let session_id = app.engine.sessions[0].id.clone();
        *app.engine.watched_worktree.lock().expect("lock") = Some(worktree.clone());
        app.engine.watched_session_id = Some(session_id.clone());

        for _ in 0..dux_core::changes_status::ERROR_WARN_THRESHOLD {
            let reaction =
                app.engine
                    .process_worker_event(dux_core::worker::WorkerEvent::ChangedFilesReady {
                        outcome: Err("git status failed: index.lock exists".to_string()),
                        worktree: worktree.clone(),
                        read: 0,
                    });
            app.apply_reaction(reaction);
        }

        assert!(
            app.status
                .message()
                .contains("cannot list the changed files"),
            "got {}",
            app.status.message()
        );
        assert!(
            app.status.snapshot().iter().any(|s| s.key.as_deref()
                == Some(dux_core::changes_status::warn_key(&session_id).as_str())),
            "the warning carries the shared key, so its withdrawal can take it down"
        );
    }

    /// When no reconnect op is stashed, the ready/failed handlers fall back to an
    /// ANONYMOUS final with byte-identical wording, preserving pre-op behavior.
    #[test]
    fn reconnect_without_op_falls_back_to_anonymous_final() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = app.engine.sessions[0].clone();

        app.apply_agent_launch_failed_view(AgentLaunchFailedOutcome::ForceReconnect {
            session_id: session.id.clone(),
            agent_label: "feat".to_string(),
            message: "boom".into(),
        });

        assert_eq!(
            app.status.message(),
            "Fresh restart failed for agent \"feat\": boom"
        );
        assert!(
            app.status.snapshot().iter().all(|s| s.key.is_none()
                || s.tone.as_str() != "error"
                || s.message != "Fresh restart failed for agent \"feat\": boom"),
            "fallback must be anonymous (no key)",
        );
    }

    #[test]
    fn launch_job_fails_before_pty_when_provider_command_is_missing() {
        let tmp = tempdir().expect("tempdir");
        let (worker_tx, worker_rx) = mpsc::channel();
        let session = test_session(tmp.path());
        let request = AgentLaunchRequest {
            tab_id: session.slot_tab_id().to_owned(),
            provider: session.provider.clone(),
            replaced_missing_provider: None,
            session,
            provider_config: crate::config::ProviderCommandConfig {
                command: "definitely-missing-provider-command".to_string(),
                args: vec!["--ignored".to_string()],
                ..Default::default()
            },
            resume: false,
            plan: dux_core::worker::LaunchPlan::as_today(dux_core::model::ConversationStart::Fresh),
            pty_size: (24, 80),
            scrollback_lines: 1_000,
            env: Vec::new(),
            project_env: None,
            identity: TerminalIdentity::default(),
            agent_environment: dux_core::agent_environment::AgentEnvironment::default(),
            kind: AgentLaunchKind::Reconnect {
                status_message: "reconnect".to_string().into(),
            },
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
        };

        dux_core::agent_job::run_agent_launch_job(request, &worker_tx, &SpawnGate::default());

        match worker_rx.recv().expect("worker event") {
            WorkerEvent::AgentLaunchFailed(data) => {
                assert!(data.message.contains("definitely-missing-provider-command"));
                assert!(data.message.contains("not found on PATH"));
            }
            _ => panic!("expected launch failure"),
        }
        assert!(worker_rx.try_recv().is_err());
    }

    #[test]
    fn agent_exit_status_message_caps_long_provider_output() {
        let long_output = "x".repeat(200);

        let message =
            agent_exit_status_message(Some(false), ExitScreen::Minimal, &long_output, None, "r");

        assert!(message.contains("Output: "));
        assert!(message.contains("…"));
        assert!(message.contains("Full output was written to the logs."));
        assert!(
            !message.contains(&long_output),
            "status should not embed the full provider output"
        );
    }

    #[test]
    fn agent_exit_status_message_concats_short_provider_output() {
        let message =
            agent_exit_status_message(Some(false), ExitScreen::Minimal, "first\nsecond", None, "r");

        assert!(message.contains("Output: first second."));
        assert!(!message.contains('|'));
        assert!(!message.contains("Full output was written"));
    }

    /// A PTY that ended at a READ ERROR says so. The read error leaves no exit
    /// status, so without this the message is word for word the one a child that
    /// was merely slow to be reaped gets: the user is told the agent exited, when
    /// dux stopped being able to read the terminal and killed it.
    #[test]
    fn agent_exit_status_message_says_a_read_error_ended_the_run() {
        let message = agent_exit_status_message(
            None,
            ExitScreen::Minimal,
            "boot\nfailed",
            Some("bad file descriptor"),
            "r",
        );

        assert!(
            message.contains("read error"),
            "the one fact no other field carries must be in the line: {message}"
        );
        assert!(
            message.contains("bad file descriptor"),
            "the error itself is what makes the line actionable: {message}"
        );
        assert!(
            message.contains("Output: boot failed."),
            "what the provider managed to print is still worth showing: {message}"
        );
        assert!(message.contains("to relaunch"));

        let ordinary =
            agent_exit_status_message(None, ExitScreen::Minimal, "boot\nfailed", None, "r");
        assert!(
            !ordinary.contains("read error"),
            "an ordinary end of input must not gain a read-error clause: {ordinary}"
        );
    }

    /// The agent exiting while it is typed into fullscreen, opened from a
    /// layout that shows only its terminal, ends the typing and the fullscreen
    /// view as it does anywhere else.
    #[test]
    fn an_agent_typed_into_from_a_terminal_only_layout_exits_out_of_fullscreen() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let session_id = app.engine.sessions[0].id.clone();
        let slot = app.engine.sessions[0].slot_tab_id().as_str().to_string();
        app.engine.providers.insert(
            dux_core::ids::TabId::new(slot),
            crate::pty::PtyClient::spawn(
                "sh",
                &["-c".to_string(), "sleep 30".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );
        app.engine
            .create_companion_terminal(&session_id, 24, 80)
            .expect("companion terminal");
        app.rebuild_left_items();
        app.reselect_left_session(&session_id);
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Left;
        app.reconcile_center_target();
        app.set_dock_layout(&session_id, crate::app::DockLayout::Term);
        app.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('i'),
            crossterm::event::KeyModifiers::NONE,
        ))
        .unwrap();
        app.reconcile_center_target();
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);

        app.apply_selected_agent_exit_status(&pruned_agent("feat/x"));
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    /// A pruned agent whose exit detached it, with no refusal recorded.
    fn pruned_agent(label: &str) -> PrunedPty {
        PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: "s1-slot".to_string(),
            owner: Some(dux_core::model::TerminalOwner::Session("s1".to_string())),
            agent_detached: true,
            label: label.to_string(),
            tab_closed: false,
            exit_success: Some(false),
            is_minimal: true,
            output_excerpt: "boom".to_string(),
            read_error: None,
            refused_resume_excerpt: None,
            closed_tab: None,
        }
    }

    /// A refused resume tells the user what the provider said and how to get out
    /// of it. Without it the line says only that the agent exited, and the words
    /// that explain why leave the screen with the pane.
    #[test]
    fn a_refused_resume_status_quotes_the_provider_and_names_the_relaunch_key() {
        let mut pty = pruned_agent("feat/x");
        pty.refused_resume_excerpt = Some(vec![
            "Resuming your conversation.".to_string(),
            "Looking for a session to continue.".to_string(),
            "Found session 9f2 for this directory.".to_string(),
            "That session cannot be continued here.".to_string(),
            "Your most recent conversation is running in the background.".to_string(),
            "Use `claude agents` to attach to it.".to_string(),
        ]);

        assert_eq!(
            pruned_agent_exit_message(&pty, "Ctrl-r"),
            "Agent \"feat/x\" could not resume its previous session; the provider said: \u{2026} \
             Your most recent conversation is running in the background. Use `claude agents` to \
             attach to it. Press \"Ctrl-r\" to try again, or run force-reconnect-agent from the \
             palette to start a fresh session; the full output is in the agent's pane."
        );
    }

    /// The names a status text carries as chips.
    fn status_text_chip_names(status: &dux_core::status_text::StatusText) -> Vec<String> {
        let prose = status
            .prose()
            .unwrap_or_else(|| panic!("flattened status {:?}", status.message()));
        prose
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// The first-commit project status draws the project as a chip in each of
    /// its three cases, and keeps it on the way to the line through the code
    /// that shows it; the refused-resume warning does too.
    #[test]
    fn the_initial_commit_status_and_a_refused_resume_draw_their_names_as_chips() {
        for repo in [
            RepoSetup::InitializedWithGitignore,
            RepoSetup::Initialized,
            RepoSetup::Existing,
        ] {
            let status = initial_commit_project_status("demo", repo);
            assert!(
                status_text_chip_names(&status).contains(&"demo".to_string()),
                "{repo:?}: {status:?}"
            );
        }

        // The add that created the commit shows the sentence it was handed.
        let folder = tempdir().expect("project folder");
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.apply_add_project_after_initial_commit(
            &folder.path().to_string_lossy(),
            "seeded",
            "main".to_string(),
            "main".to_string(),
            (true, true, None),
        );
        let (_, _, shown) = app
            .status
            .most_recent_tui_status()
            .expect("the first-commit status is on the line");
        assert!(
            shown
                .segments()
                .is_some_and(|segments| segments.iter().any(|segment| matches!(
                    segment,
                    dux_core::prose::ProseSegment::Name { name, quoted: true }
                        if name == "seeded"
                ))),
            "the project must stay a chip on its way to the line: {shown:?}"
        );

        let mut pty = pruned_agent("feat/x");
        pty.refused_resume_excerpt =
            Some(vec!["That session cannot be continued here.".to_string()]);
        let status = pruned_agent_exit_message(&pty, "Ctrl-r");
        assert!(
            status_text_chip_names(&status).contains(&"feat/x".to_string()),
            "{status:?}"
        );

        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.apply_selected_agent_exit_status(&pty);
        let (_, _, shown) = app
            .status
            .most_recent_tui_status()
            .expect("the refused resume is on the line");
        assert!(
            shown
                .segments()
                .is_some_and(|segments| segments.iter().any(|segment| matches!(
                    segment,
                    dux_core::prose::ProseSegment::Name { name, quoted: true }
                        if name == "feat/x"
                ))),
            "the agent must stay a chip on its way to the line: {shown:?}"
        );
    }

    /// An ordinary exit keeps the wording it had.
    #[test]
    fn an_ordinary_agent_exit_status_is_unchanged() {
        let message = pruned_agent_exit_message(&pruned_agent("feat/x"), "Ctrl-r");
        assert_eq!(
            message,
            agent_exit_status_message(Some(false), ExitScreen::Minimal, "boom", None, "Ctrl-r"),
            "with no refusal recorded the line is the ordinary exit message"
        );
        assert!(!message.contains("could not resume"));
    }

    #[test]
    fn fork_worker_requires_name_from_prompt() {
        let tmp = tempdir().expect("tempdir");
        let paths = DuxPaths {
            config_path: tmp.path().join("config.toml"),
            sessions_db_path: tmp.path().join("sessions.sqlite3"),
            worktrees_root: tmp.path().join("worktrees"),
            lock_path: tmp.path().join("dux.lock"),
            socket_path: tmp.path().join("dux.sock"),
            root: tmp.path().to_path_buf(),
        };
        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: tmp.path().to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        };
        let now = Utc::now();
        let source_session = AgentSession {
            id: "session-1".to_string(),
            slot_tab_id: "session-1-slot".to_string(),
            provider: ProviderKind::from_str("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: project.id.clone(),
                    project_path: Some(project.path.clone()),
                    source_branch: "main".to_string(),
                    branch_name: "agent-branch".to_string(),
                    initial_branch: "agent-branch".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: tmp.path().join("source").to_string_lossy().to_string(),
                },
            ),
        };
        let (worker_tx, worker_rx) = mpsc::channel();

        dux_core::agent_job::run_create_agent_job(
            CreateAgentRequest::ForkSession {
                project,
                source_session: Box::new(source_session),
                source_label: "agent-branch".to_string(),
                custom_name: None,
            },
            paths,
            &dux_core::test_provider::harmless_config(),
            &worker_tx,
            (80, 24),
            "op-test".to_string(),
            dux_core::term_identity::TerminalIdentity::default(),
            CreateJobRegistries::default(),
            dux_core::model::ConversationStart::Fresh,
        );

        match worker_rx.recv().expect("worker event") {
            WorkerEvent::CreateAgentFailed { message, .. } => {
                assert_eq!(message, "Forking an agent requires choosing a name first.");
            }
            _ => panic!("expected missing-name failure"),
        }
        assert!(worker_rx.try_recv().is_err());
    }

    /// Deliver worker events until the reload's own answer, found by its key,
    /// is on the status line's queue, and no further. The test app's agent folder
    /// is not a worktree, so the changed-files read the reload starts ends in an
    /// error, which takes the line and drops the answer when it lands after it.
    fn drain_until_the_reload_answers(app: &mut App) {
        crate::app::test_support::drain_worker_events_until(app, "the reload's answer", |app| {
            app.status.snapshot().iter().any(|status| {
                status.key.as_deref() == Some(dux_core::wire::status_keys::CONFIG_RELOAD)
            })
        });
    }

    /// A `[server]` setting only takes effect when a listener binds, so the
    /// terminal UI must say so on its own reload rather than leaving the news to
    /// a browser that may not be connected.
    #[test]
    fn a_reload_that_changes_a_server_setting_warns_on_the_terminal_ui() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let mut config = app.engine.config.clone();
        config.server.port += 1;
        // A client that asked for this reload waits on its record.
        app.engine.open_operation(
            "reload-op",
            dux_core::operations::OperationKind::ConfigReload,
        );
        app.engine
            .operations
            .await_reload("reload-op", dux_core::engine::ReloadSlot::Now);
        app.engine.operations.reload_closed();

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));
        drain_until_the_reload_answers(&mut app);

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            tone,
            StatusTone::Warning,
            "the last word is the warning: {message}"
        );
        assert!(
            message.contains("server"),
            "the warning names what needs restarting: {message}"
        );
        let record = app
            .engine
            .operations
            .peek("reload-op", std::time::Instant::now())
            .expect("the record is kept");
        assert_eq!(
            record.state,
            dux_core::operations::OperationState::Succeeded
        );
        assert!(
            record.message.starts_with(
                "Configuration reloaded. New settings are active now. Server settings changed"
            ),
            "{}",
            record.message
        );
    }

    #[test]
    fn a_reload_that_leaves_the_server_section_alone_warns_about_nothing() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let mut config = app.engine.config.clone();
        config.ui.diff_tab_width += 1;

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));
        drain_until_the_reload_answers(&mut app);

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            tone,
            StatusTone::Info,
            "nothing bound has drifted: {message}"
        );
    }

    /// `color` reaches only the `dux server` console, which neither the flip nor
    /// the background server builds, so telling a terminal UI user to restart
    /// anything would name a restart that changes nothing they can see.
    #[test]
    fn a_reload_that_changes_only_the_console_color_warns_about_nothing() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let mut config = app.engine.config.clone();
        config.server.color = "never".to_string();

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));
        drain_until_the_reload_answers(&mut app);

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            tone,
            StatusTone::Info,
            "nothing the terminal UI binds moved: {message}"
        );
    }

    /// The copy is chosen by whether a listener is up on this process, so the
    /// choice must read the live companion rather than a remembered flag.
    #[test]
    fn a_serving_terminal_ui_gets_the_stop_and_start_wording_on_a_startup_bound_change() {
        // A bind setting and each of the four server log settings: the log is
        // opened when the serve starts, so a running one cannot adopt them.
        type Change = fn(&mut dux_core::config::ServerConfig);
        let changes: [(&str, Change); 15] = [
            ("host", |server| server.host = "0.0.0.0".into()),
            ("port", |server| server.port += 1),
            ("max_websocket_events_connections", |server| {
                server.max_websocket_events_connections += 1;
            }),
            ("max_websocket_agent_connections", |server| {
                server.max_websocket_agent_connections += 1;
            }),
            ("max_websocket_terminal_connections", |server| {
                server.max_websocket_terminal_connections += 1;
            }),
            ("max_websocket_tab_connections", |server| {
                server.max_websocket_tab_connections += 1;
            }),
            ("max_websocket_tabs_per_agent", |server| {
                server.max_websocket_tabs_per_agent += 1;
            }),
            ("file_drop_max_bytes", |server| {
                server.file_drop_max_bytes += 1;
            }),
            ("file_drop_max_concurrency", |server| {
                server.file_drop_max_concurrency += 1;
            }),
            ("tree_list_max_concurrency", |server| {
                server.tree_list_max_concurrency += 1;
            }),
            ("release_notes_max_concurrency", |server| {
                server.release_notes_max_concurrency += 1;
            }),
            ("log_path", |server| server.log_path = "other.log".into()),
            ("log_max_bytes", |server| server.log_max_bytes += 1),
            ("log_keep", |server| server.log_keep += 1),
            ("log_compress", |server| {
                server.log_compress = !server.log_compress;
            }),
        ];
        for (setting, change) in changes {
            let (companion, _recorded) =
                crate::app::background_server::tests::FakeCompanion::serving();
            let mut app =
                crate::app::test_support::test_app(crate::app::test_support::default_bindings());
            app.engine.config.server.serve_while_tui = true;
            app.companion = Some(companion);
            let mut config = app.engine.config.clone();
            // Kept on, or the reload's own live switch stops the serve before the
            // warning is chosen and the copy would be right for the wrong reason.
            config.server.serve_while_tui = true;
            change(&mut config.server);

            app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));

            let (tone, message) = app.status.most_recent_tui().expect("a status");
            assert_eq!(tone, StatusTone::Warning, "{setting}");
            assert!(
                message.contains(&format!("({setting})")),
                "{setting}: the warning names what changed: {message}"
            );
            assert!(
                message.contains("Stop the background server and start it again"),
                "{setting}: a serving companion picks the stop-and-start copy: {message}"
            );
        }
    }

    /// A config the engine adopted after its own apply failed runs the same
    /// comparison a successful reload does: a bind change still owes the
    /// restart warning.
    #[test]
    fn an_adopted_config_runs_the_reload_comparison() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let before = app.engine.config.clone();
        app.engine.config.server.port += 1;

        app.apply_reaction(EventReaction::ConfigAdopted {
            github_was_enabled: before.ui.github_integration,
            before: Box::new(before),
            error: "the session database could not be read".to_string(),
        });

        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            message,
            server_restart_warning(BackgroundServing::Idle, &["port"])
        );
    }

    #[test]
    fn an_idle_terminal_ui_gets_the_next_start_wording_on_a_bind_or_socket_change() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        assert!(!app.background_server_is_serving());
        let mut config = app.engine.config.clone();
        config.server.port += 1;

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));

        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            message,
            server_restart_warning(BackgroundServing::Idle, &["port"])
        );
        assert_eq!(
            message,
            "Server settings changed in config (port). Nothing is serving right now, so they apply the next time a server starts."
        );

        // The control socket is bound once per process: a new path waits for
        // dux itself to start again, serving or not.
        let mut config = app.engine.config.clone();
        config.server.control_socket = "/run/user/1000/dux.sock".to_string();

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(tone, StatusTone::Warning);
        assert!(message.contains("control_socket"), "{message}");
        assert!(message.contains("next time dux starts"), "{message}");
    }

    /// The restart is owed until the user performs it, so unlike an ordinary
    /// warning this one is not on a timer.
    #[test]
    fn the_server_restart_warning_holds_the_line_until_the_user_acts() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let window = std::time::Duration::from_secs(6);
        app.status.set_clear_after(window);
        let mut config = app.engine.config.clone();
        config.server.port += 1;

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));

        let now = std::time::Instant::now();
        let _ = app
            .status
            .tick(now + window * 4, dux_core::statusline::BUSY_TIMEOUT);
        let (_, message) = app
            .status
            .most_recent_tui()
            .expect("the restart warning must survive the warning window");
        assert_eq!(
            message,
            server_restart_warning(BackgroundServing::Idle, &["port"])
        );
    }

    #[test]
    fn the_server_restart_warning_names_the_background_server_only_while_it_serves() {
        let serving = server_restart_warning(BackgroundServing::Serving, &["port"]);
        let idle = server_restart_warning(BackgroundServing::Idle, &["port"]);
        assert_ne!(serving, idle);
        assert!(
            serving.contains("background server"),
            "a serving terminal UI is told what to stop and start: {serving}"
        );
        assert!(
            !idle.contains("background server"),
            "an idle one is told when the change applies instead: {idle}"
        );
    }

    /// The pull is best-effort: a broken checkout does not abort creation at the
    /// pull stage; the job proceeds and fails later, on the real problem (here:
    /// the leading branch cannot exist in a directory that is not a repo).
    #[test]
    fn fresh_worker_survives_pull_failure_and_fails_on_the_missing_repo_instead() {
        let tmp = tempdir().expect("tempdir");
        let paths = DuxPaths {
            config_path: tmp.path().join("config.toml"),
            sessions_db_path: tmp.path().join("sessions.sqlite3"),
            worktrees_root: tmp.path().join("worktrees"),
            lock_path: tmp.path().join("dux.lock"),
            socket_path: tmp.path().join("dux.sock"),
            root: tmp.path().to_path_buf(),
        };
        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: tmp.path().join("not-a-repo").to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::from_str("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: None,
        };
        let (worker_tx, worker_rx) = mpsc::channel();

        dux_core::agent_job::run_create_agent_job(
            CreateAgentRequest::NewProject {
                project,
                custom_name: Some("agent-branch".to_string()),
                use_existing_branch: false,
                pull_before_create: true,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            paths,
            &dux_core::test_provider::harmless_config(),
            &worker_tx,
            (80, 24),
            "op-create-1".to_string(),
            dux_core::term_identity::TerminalIdentity::default(),
            CreateJobRegistries::default(),
            dux_core::model::ConversationStart::Fresh,
        );

        match worker_rx.recv().expect("worker event") {
            WorkerEvent::CreateAgentProgress {
                status_op_id,
                message,
            } => {
                // The progress carries the opaque op id passed into the job, not a
                // content-addressable create:{project_id} key.
                assert_eq!(status_op_id, "op-create-1");
                assert_eq!(
                    message,
                    "Pulling latest changes for project \"demo\" before creating the agent..."
                );
            }
            _ => panic!("expected pre-create pull progress"),
        }
        let mut failure = None;
        while let Ok(event) = worker_rx.try_recv() {
            if let WorkerEvent::CreateAgentFailed { message, .. } = event {
                failure = Some(message);
            }
        }
        let failure = failure.expect("a directory that is not a repo must still fail creation");
        assert!(
            !failure.contains("Failed to pull latest changes"),
            "the pull must not abort creation: {failure}"
        );
        assert!(
            failure.contains("leading branch \"main\" no longer exists locally"),
            "creation fails on the real problem instead: {failure}"
        );
    }

    /// A launch that ends with nothing to say still has to take its spinner
    /// down, and the spinner it has to take down is usually KEYED. Writing an
    /// empty unkeyed message did that back when the line was most-recent-wins;
    /// against a keyed busy on a queued line it does nothing at all, and the
    /// spinner sits there until the busy timeout calls it timed out, which it
    /// was not.
    #[test]
    fn a_launch_with_nothing_to_say_takes_the_keyed_spinner_down() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.status.set(
            std::time::Instant::now(),
            Some("reconnect:session-1".to_string()),
            StatusTone::Busy,
            "Reconnecting\u{2026}",
        );
        assert_eq!(app.status.tone(), StatusTone::Busy);

        app.resolve_reconnect_op_or("session-1", &dux_core::engine::LaunchOutcome::Missing);

        assert!(
            app.status.most_recent_tui().is_none(),
            "the spinner must be gone, not waiting on the busy timeout: {:?}",
            app.status.most_recent_tui()
        );
    }

    /// The reaper's detach outcome has to travel the whole way to the status
    /// line. Everything before this seam is engine state nobody sees; a final
    /// the seam drops leaves a spinner up until the busy timeout guesses at it.
    #[test]
    fn a_detach_outcome_reaches_the_status_line() {
        let worktree = tempdir().expect("worktree");
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let session = test_session(worktree.path());
        let session_id = session.id.clone();
        app.engine.sessions.push(session);
        app.engine.providers.insert(
            dux_core::ids::TabId::new(format!("{session_id}-slot")),
            crate::pty::PtyClient::spawn("cat", &[], worktree.path(), 24, 80, 1000)
                .expect("spawn provider"),
        );

        let dux_core::engine::DetachSessionOutcome::Started { busy, .. } =
            app.engine.begin_detach_session(&session_id)
        else {
            panic!("a live agent detaches");
        };
        app.status.set(
            std::time::Instant::now(),
            Some(dux_core::engine::detach_status_key(&session_id)),
            dux_core::statusline::StatusTone::Busy,
            busy,
        );
        assert_eq!(
            app.status.tone(),
            dux_core::statusline::StatusTone::Busy,
            "the spinner is up while the child is being waited out"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.status.tone() == dux_core::statusline::StatusTone::Busy {
            app.apply_reaped_terminations();
            assert!(
                std::time::Instant::now() < deadline,
                "the detach outcome never reached the status line"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            app.status.text().contains("shut down and is now detached"),
            "the outcome replaces the spinner in words: {}",
            app.status.text()
        );
    }

    /// A detach the user ASKED for is not an agent falling over, and must not be
    /// announced as one while a different agent is selected.
    ///
    /// The two travel different roads (a detach moves its processes to the
    /// terminating set, so the exit prune never sees them), and this is what
    /// keeps them apart: one deliberate act, one sentence.
    #[test]
    fn a_deliberate_detach_of_an_unselected_agent_says_only_that_it_detached() {
        let worktree = tempdir().expect("worktree");
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let selected = app
            .selected_session()
            .expect("test_app selects an agent")
            .id
            .clone();
        let mut other = test_session(worktree.path());
        other.id = "session-2".to_string();
        other.slot_tab_id = "session-2-slot".to_string();
        other.title = Some("the other agent".to_string());
        app.engine.sessions.push(other);
        assert_ne!(
            selected, "session-2",
            "the detached agent is not the selected one"
        );
        app.engine.providers.insert(
            dux_core::ids::TabId::new("session-2-slot"),
            crate::pty::PtyClient::spawn("cat", &[], worktree.path(), 24, 80, 1000)
                .expect("spawn provider"),
        );

        let dux_core::engine::DetachSessionOutcome::Started { busy, .. } =
            app.engine.begin_detach_session("session-2")
        else {
            panic!("a live agent detaches");
        };
        assert!(
            !app.engine
                .providers
                .contains_key(dux_core::ids::TabIdRef::new("session-2-slot")),
            "the detach takes the process out of the set the exit prune reads"
        );
        app.status.set(
            std::time::Instant::now(),
            Some(dux_core::engine::detach_status_key("session-2")),
            dux_core::statusline::StatusTone::Busy,
            busy,
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.status.tone() == dux_core::statusline::StatusTone::Busy {
            app.apply_reaped_terminations();
            app.apply_pruned_pty_events();
            assert!(
                !app.status.text().contains("exited"),
                "a detach the user asked for is not an exit to report: {}",
                app.status.text()
            );
            assert!(
                std::time::Instant::now() < deadline,
                "the detach outcome never reached the status line"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            app.status.text().contains("detached"),
            "the one sentence is the detach's own: {}",
            app.status.text()
        );
    }

    /// A resuming launch of `tab_id` this surface started, landed: what makes a
    /// later fallback for that tab this surface's.
    fn land_a_resume_started_here(app: &mut App, tab_id: &str) {
        let session = app.engine.sessions[0].clone();
        app.tui_launched_ptys.insert(tab_id.to_string());
        app.engine
            .resume_fallback_candidates
            .insert(TabId::new(tab_id.to_string()), std::time::Instant::now());
        app.apply_agent_launch_ready_view(AgentLaunchReadyOutcome {
            tab_id: tab_id.to_string(),
            session,
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Resumed.".to_string().into(),
            },
        });
    }

    fn fallback_ready(app: &App, tab_id: &str) -> AgentLaunchReadyOutcome {
        let session = app.engine.sessions[0].clone();
        AgentLaunchReadyOutcome {
            tab_id: tab_id.to_string(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: dux_core::statusline::QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::ResumeFallback {
                session_id: session.id.clone(),
                status_message: "Fresh restart.".to_string().into(),
            },
        }
    }

    /// A fallback lands only on the pane actually on screen: not over a diff
    /// opened since the resume started, and not on another tab of the same
    /// agent that has focus.
    #[test]
    fn a_resume_fallback_lands_only_on_the_pane_that_is_on_screen() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        land_a_resume_started_here(&mut app, &slot);
        app.center_mode = CenterMode::Diff {
            lines: std::sync::Arc::new(Vec::new()),
            scroll: 0,
            gutter_width: 0,
            worktree_path: String::new(),
            rel_path: "a.rs".to_string(),
        };
        let outcome = fallback_ready(&app, &slot);
        app.apply_agent_launch_ready_view(outcome);
        assert!(
            matches!(app.center_mode, CenterMode::Diff { .. }),
            "the diff opened since the resume stays on screen"
        );

        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        land_a_resume_started_here(&mut app, "tab-x");
        let session_id = app.engine.sessions[0].id.clone();
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        app.set_focused_tab(&session_id, &slot);
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let outcome = fallback_ready(&app, "tab-x");
        app.apply_agent_launch_ready_view(outcome);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// The claim on a tab's fallback lives only while that tab can still fall
    /// back: a resume that ended normally, followed by the agent's delete,
    /// leaves no claim behind.
    #[test]
    fn a_fallback_claim_is_retired_once_the_tab_can_no_longer_fall_back() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let slot = app.engine.sessions[0].slot_tab_id().to_string();
        let client = crate::pty::PtyClient::spawn(
            "/bin/sh",
            &[
                "-c".to_string(),
                "echo resumed the conversation; exit 0".to_string(),
            ],
            Path::new("."),
            24,
            80,
            1_000,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot.clone()), client);
        app.engine
            .mark_session_status("session-1", crate::model::SessionStatus::Active);
        land_a_resume_started_here(&mut app, &slot);
        assert!(app.tui_fallback_tabs.contains(&slot));

        crate::app::test_support::wait_for_pty_eof(&mut app, &slot);
        app.drain_events();
        app.do_delete_session("session-1", dux_core::engine::WorktreeOnDelete::Keep, None)
            .expect("delete the agent");

        assert!(
            app.tui_fallback_tabs.is_empty(),
            "{:?}",
            app.tui_fallback_tabs
        );
    }

    /// The sentence after a checkout-then-add or an initial-commit add names the
    /// project by its given name, or its folder's own name when none was given.
    #[test]
    fn the_add_project_follow_up_sentences_name_the_project_not_its_path() {
        let cases = [("My App", "My App"), ("", "repo")];
        for (name, shown) in cases {
            for initial_commit in [false, true] {
                let mut app = crate::app::test_support::test_app(
                    crate::app::test_support::default_bindings(),
                );
                let path = "/home/u/src/repo".to_string();
                let reaction = if initial_commit {
                    EventReaction::AddProjectAfterInitialCommit {
                        path,
                        name: name.to_string(),
                        branch: "main".to_string(),
                        leading_branch: "main".to_string(),
                        initialized_repo: false,
                        seeded_gitignore: false,
                        seed_warning: None,
                        status_op_id: None,
                    }
                } else {
                    EventReaction::AddProjectAfterBranchCheckout {
                        path,
                        name: name.to_string(),
                        target_branch: "main".to_string(),
                        leading_branch: "main".to_string(),
                        status_op_id: None,
                    }
                };
                app.apply_reaction(reaction);
                let (_, message) = app.status.most_recent_tui().expect("a status");
                assert!(
                    message.contains(&format!("added project \"{shown}\" to workspace")),
                    "initial_commit={initial_commit} name={name:?}: {message}"
                );
            }
        }
    }

    /// The names the status on the line carries as chips.
    fn status_chip_names(app: &App) -> Vec<String> {
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("a status on the line");
        let prose = status_text
            .prose()
            .unwrap_or_else(|| panic!("flattened status {:?}", status_text.message()));
        prose
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// The worker statuses that name a provider, a branch, a project or an
    /// agent draw each as a chip.
    #[test]
    fn worker_statuses_draw_the_names_they_carry_as_chips() {
        let inspection = || dux_core::worker::CreateAgentBranchInspection {
            current_branch: "main".to_string(),
            leading_branch: "main".to_string(),
            copy_start_warning: None,
        };

        // 1. A support tab exited: the provider is a chip.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.apply_exited_agent_tab(
            Some("claude".to_string()),
            crate::theme::FocusState::Focused,
        );
        assert!(
            status_chip_names(&app).contains(&"claude".to_string()),
            "{}",
            app.status.text()
        );

        // 2. A project added after its branch was checked out names both.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let folder = tempdir().expect("project folder");
        app.apply_add_project_after_branch_checkout(
            &folder.path().to_string_lossy(),
            "added-demo",
            "main",
            "main".to_string(),
        );
        let names = status_chip_names(&app);
        assert!(
            names.contains(&"added-demo".to_string()) && names.contains(&"main".to_string()),
            "{names:?}"
        );

        // 3. A create whose project was removed while the branch was saved.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let mut gone = app.engine.projects[0].clone();
        gone.id = "project-gone".to_string();
        app.continue_after_base_saved(gone, inspection(), None);
        assert!(
            status_chip_names(&app).contains(&app.engine.projects[0].name.clone()),
            "{}",
            app.status.text()
        );

        // 4. The name prompt a blocker kept from opening.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project_name = app.engine.projects[0].name.clone();
        app.input_target = crate::app::InputTarget::MacroText;
        app.continue_after_base_saved(
            app.engine.projects[0].clone(),
            inspection(),
            Some(Ok(BaseSaved::Saved)),
        );
        assert!(
            status_chip_names(&app).contains(&project_name),
            "{}",
            app.status.text()
        );

        // 5. The branch check that lets the name prompt open.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project_name = app.engine.projects[0].name.clone();
        app.continue_after_base_saved(
            app.engine.projects[0].clone(),
            inspection(),
            Some(Ok(BaseSaved::Saved)),
        );
        assert!(
            status_chip_names(&app).contains(&project_name),
            "{}",
            app.status.text()
        );

        // 6. An agent dux could not reopen at startup.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.apply_agent_launch_failed_view(AgentLaunchFailedOutcome::StartupAutoReopen {
            session_id: "session-1".to_string(),
            agent_label: "feat-login".to_string(),
            message: "nope".into(),
        });
        assert!(
            status_chip_names(&app).contains(&"feat-login".to_string()),
            "{}",
            app.status.text()
        );

        // 7. A tab whose launch failed.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.apply_agent_launch_failed_view(AgentLaunchFailedOutcome::Tab {
            session_id: "session-1".to_string(),
            tab_id: "session-1-slot".to_string(),
            agent_label: "feat-login".to_string(),
            message: "nope".into(),
        });
        assert!(
            status_chip_names(&app).contains(&"feat-login".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// A branch dux found but could not keep is what the user has to act on, so
    /// the sentence that follows the failure must not take it off the line.
    #[test]
    fn a_refused_config_update_after_a_saved_branch_stays_on_the_line() {
        let inspection = || dux_core::worker::CreateAgentBranchInspection {
            current_branch: "main".to_string(),
            leading_branch: "main".to_string(),
            copy_start_warning: None,
        };

        // 1. The write fails, as it does on a full disk or a read-only folder.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project = app.engine.projects[0].clone();
        // config.toml is a folder, so writing the file over it fails.
        std::fs::create_dir(app.engine.paths.config_path.clone()).expect("block config.toml");
        app.continue_after_base_saved(project, inspection(), Some(Ok(BaseSaved::Saved)));
        assert!(
            app.status
                .text()
                .contains("config.toml could not be updated"),
            "{}",
            app.status.text()
        );

        // 2. The session database cannot take the branch.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project = app.engine.projects[0].clone();
        app.continue_after_base_saved(
            project,
            inspection(),
            Some(Err("the database is locked".to_string())),
        );
        assert!(
            app.status
                .text()
                .contains("the session database could not be updated"),
            "{}",
            app.status.text()
        );

        // 3. An earlier write to config.toml is still writing, so this one is
        // refused with the sentence that names what it was writing. Holding the
        // file's lock keeps the earlier write out however fast the writer is.
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine
            .config_writer
            .set_eager_wait(std::time::Duration::ZERO);
        let held = dux_core::config_write::ConfigFileLock::acquire(&app.engine.paths.config_path)
            .expect("the config lock");
        let project = app.engine.projects[0].clone();
        app.continue_after_base_saved(project.clone(), inspection(), Some(Ok(BaseSaved::Saved)));
        drop(held);
        // The first ask opened the name prompt, so the second ask goes through
        // the sentence that says its prompt was not opened.
        assert!(
            matches!(app.prompt, crate::app::PromptState::NameNewAgent { .. }),
            "the first ask left the name prompt open: {:?}",
            app.prompt
        );
        app.continue_after_base_saved(project, inspection(), Some(Ok(BaseSaved::Saved)));
        let text = app.status.text();
        assert_eq!(app.status.tone(), StatusTone::Error, "{text}");
        assert!(text.contains("Another change is still running"), "{text}");
        assert!(
            !text.contains("Branch check complete"),
            "the refusal is on the line, not that sentence: {text}"
        );
        assert!(
            !text.contains("was not opened"),
            "the refusal is on the line, not that sentence: {text}"
        );
        assert!(
            status_chip_names(&app).contains(&app.engine.projects[0].name.clone()),
            "the write in the way names its project as a chip: {text}"
        );
    }

    /// A branch save whose worker stops without answering says so on the line,
    /// naming the project as a chip, and nothing that would follow it takes that
    /// away.
    #[test]
    fn a_branch_save_that_stops_keeps_its_sentence_on_the_line() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project = app.engine.projects[0].clone();
        let project_name = project.name.clone();
        crate::app::ui_jobs::fail_next_ui_job_worker();
        app.apply_continue_create_agent_after_inspection(
            project,
            dux_core::worker::CreateAgentBranchInspection {
                current_branch: "main".to_string(),
                leading_branch: "main".to_string(),
                copy_start_warning: None,
            },
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.ui_jobs.is_idle() {
            assert!(
                std::time::Instant::now() < deadline,
                "the branch save never answered"
            );
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let text = app.status.text();
        assert_eq!(app.status.tone(), StatusTone::Error, "{text}");
        assert!(
            text.contains("could not finish saving the branch it found for project "),
            "{text}"
        );
        assert!(!text.contains("Branch check complete"), "{text}");
        assert!(!text.contains("was not opened"), "{text}");
        assert!(
            status_chip_names(&app).contains(&project_name),
            "the project the save stopped for is a chip: {text}"
        );
    }
    /// When the engine's own apply of a reload fails (a reload with deferred
    /// commands), it keeps the new config: the view follows it, the pending
    /// reload resolves as an apply that failed rather than a refused file,
    /// and both surfaces read that the new settings are in force. A plain
    /// reload failure (the file was refused) leaves the view alone, unsaved
    /// resize included.
    #[test]
    fn an_adopted_reload_moves_the_view_and_a_refused_one_leaves_it() {
        use dux_core::engine::EventReaction;
        let mut app = test_app(default_bindings());
        assert_ne!(app.left_width_pct, 37);
        app.engine.config.ui.left_width_pct = 37;
        app.engine.config.ui.show_changes_pane = false;
        // Clients that asked for these two reloads wait on their records.
        let ask_for_a_reload = |app: &mut App, id: &str| {
            app.engine
                .open_operation(id, dux_core::operations::OperationKind::ConfigReload);
            app.engine
                .operations
                .await_reload(id, dux_core::engine::ReloadSlot::Now);
            app.engine.operations.reload_closed();
        };
        let record_of = |app: &App, id: &str| {
            app.engine
                .operations
                .peek(id, std::time::Instant::now())
                .expect("the record is kept")
        };
        ask_for_a_reload(&mut app, "refused-reload");
        app.apply_reaction(EventReaction::OpenConfigReloadFailedModal(
            "the file is not valid TOML".to_string(),
        ));
        assert_ne!(app.left_width_pct, 37, "a refused reload adopts nothing");
        let refused = record_of(&app, "refused-reload");
        assert_eq!(refused.state, dux_core::operations::OperationState::Failed);
        assert_eq!(
            refused.message,
            "Config reload failed: the file is not valid TOML"
        );
        app.prompt = PromptState::None;
        ask_for_a_reload(&mut app, "adopted-reload");
        let mut before = app.engine.config.clone();
        before.ui.left_width_pct = 20;
        before.ui.show_changes_pane = true;
        while app.engine.worker_rx.try_recv().is_ok() {}
        app.apply_reaction(EventReaction::ConfigAdopted {
            github_was_enabled: before.ui.github_integration,
            before: Box::new(before),
            error: "the session database could not be read".to_string(),
        });
        assert_eq!(app.left_width_pct, 37);
        assert!(app.panes.right_hidden);
        assert!(
            !matches!(app.prompt, PromptState::ConfigReloadFailed { .. }),
            "the config was not refused"
        );
        let said = std::iter::from_fn(|| app.engine.worker_rx.try_recv().ok())
            .find_map(|event| match event {
                dux_core::worker::WorkerEvent::PollerStatus(status) => Some(status),
                _ => None,
            })
            .expect("the outcome rides the lane both surfaces drain");
        assert!(said.message.contains("in force"), "{}", said.message);
        assert!(
            said.message.contains("session database"),
            "{}",
            said.message
        );
        let adopted = record_of(&app, "adopted-reload");
        assert_eq!(adopted.state, dux_core::operations::OperationState::Partial);
        assert!(
            adopted.message.contains("session database"),
            "{}",
            adopted.message
        );
    }

    /// The name prompt the save leads to is not opened over a pane taking
    /// keystrokes.
    #[test]
    fn the_name_prompt_after_the_save_does_not_open_over_an_interactive_pane() {
        let mut app = test_app(default_bindings());
        inspect_and_hold_the_save(&mut app);
        app.input_target = InputTarget::Agent;

        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(matches!(app.prompt, PromptState::None), "{:?}", app.prompt);
        let said: Vec<String> = app
            .status
            .snapshot()
            .into_iter()
            .map(|status| status.message)
            .collect();
        assert!(
            said.iter()
                .any(|message| message.contains("a pane is taking your keystrokes")),
            "{said:?}"
        );
    }

    #[test]
    fn imported_managed_worktree_is_tracked_for_resume_fallback() {
        let mut app = test_app(default_bindings());
        let worktree = app
            .engine
            .paths
            .worktrees_root
            .join("demo")
            .join("imported");
        std::fs::create_dir_all(&worktree).expect("imported worktree");
        let session = AgentSession {
            id: "imported-session".to_string(),
            slot_tab_id: "imported-session-slot".to_string(),
            provider: ProviderKind::from_str("codex"),
            title: Some("imported".to_string()),
            started_providers: vec!["codex".to_string()],
            desired_running: true,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: app.engine.projects[0].id.clone(),
                    project_path: Some(app.engine.projects[0].path.clone()),
                    source_branch: "main".to_string(),
                    branch_name: "main".to_string(),
                    initial_branch: "main".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
            ),
        };
        let args = vec!["-c".to_string(), "sleep 1".to_string()];
        let client = PtyClient::spawn("/bin/sh", &args, &worktree, 24, 80, 1_000)
            .expect("spawn imported agent");

        let request = app.agent_launch_request(
            session.clone(),
            dux_core::model::ConversationStart::Resume,
            AgentLaunchKind::Create {
                birth_identity: None,
                status_message: "imported".to_string().into(),
                status_warns: false,
                status_notes: None,
                pull_request_pin: None,
                repo_path: app.engine.projects[0].path.clone(),
                owns_worktree: false,
                startup_result: None,
                status_op_id: String::new(),
            },
        );
        app.engine
            .worker_tx
            .send(WorkerEvent::AgentLaunchReady(Box::new(
                crate::app::AgentLaunchReadyData {
                    request,
                    client,
                    spawn_ticket: None,
                    held_back: None,
                },
            )))
            .unwrap();
        app.drain_events();

        assert!(
            app.engine
                .resume_fallback_candidates
                .contains_key(session.slot_tab_id())
        );
        assert_eq!(
            app.engine
                .sessions
                .iter()
                .find(|candidate| candidate.id == session.id)
                .and_then(|candidate| candidate.title.as_deref()),
            Some("imported")
        );
    }

    #[test]
    fn resolved_pull_request_prefills_name_prompt_with_head_branch() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Ok(ResolvedPullRequest {
                    project,
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                    number: 42,
                    title: "Fix issue".to_string(),
                    state: "OPEN".to_string(),
                    head_ref_name: "feature/pr-42".to_string(),
                    custom_name: None,
                    review_copy: ReviewCopyConsent::default(),
                    ask_id: None,
                    project_remote: None,
                }),
                status_op_id: None,
            })
            .expect("send PR resolution");
        app.drain_events();

        match &app.prompt {
            PromptState::NameNewAgent { input, request, .. } => {
                assert_eq!(input.text, "feature/pr-42");
                match request {
                    CreateAgentRequest::PullRequest {
                        number,
                        head_branch,
                        custom_name,
                        ..
                    } => {
                        assert_eq!(*number, 42);
                        assert_eq!(head_branch, "feature/pr-42");
                        assert_eq!(custom_name.as_deref(), Some("feature/pr-42"));
                    }
                    other => panic!("expected PullRequest request, got {other:?}"),
                }
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    /// A pull request's head branch is somebody else's text. The name the
    /// prompt seeds (visible and editable) drops the bidi controls that would
    /// redraw the dialog around it, while the head branch the create looks up
    /// keeps its exact bytes.
    #[test]
    fn a_pull_request_head_branch_seeds_the_name_without_bidi_controls() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let crafted = "feat\u{202E}txt.exe";

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Ok(ResolvedPullRequest {
                    project,
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                    number: 42,
                    title: "Fix issue".to_string(),
                    state: "OPEN".to_string(),
                    head_ref_name: crafted.to_string(),
                    custom_name: None,
                    review_copy: ReviewCopyConsent::default(),
                    ask_id: None,
                    project_remote: None,
                }),
                status_op_id: None,
            })
            .expect("send PR resolution");
        app.drain_events();

        let PromptState::NameNewAgent { input, request, .. } = &app.prompt else {
            panic!("expected name-new-agent prompt, got {:?}", app.prompt);
        };
        assert_eq!(input.text, "feattxt.exe");
        let CreateAgentRequest::PullRequest {
            head_branch,
            custom_name,
            ..
        } = request
        else {
            panic!("expected PullRequest request, got {request:?}");
        };
        assert_eq!(head_branch, crafted, "the lookup keeps the exact ref");
        assert_eq!(custom_name.as_deref(), Some("feattxt.exe"));
    }

    /// A lookup that answers after the user asked for another one opens nothing:
    /// only the answer to the lookup still awaited is theirs to act on.
    #[test]
    fn a_stale_pull_request_lookup_does_not_open_its_prompt() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let first = register_pr_lookup_op(&mut app, &project.name);
        register_pr_lookup_op(&mut app, &project.name);

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Ok(resolved_pull_request(&project, 41, "feature/first")),
                status_op_id: Some(first),
            })
            .expect("send the stale resolution");
        app.drain_events();

        assert!(
            matches!(app.prompt, PromptState::None),
            "the stale lookup must not open its prompt, got {:?}",
            app.prompt
        );
    }

    #[test]
    fn pr_lookup_success_clears_its_keyed_busy_and_opens_prompt() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let op_id = register_pr_lookup_op(&mut app, &project.name);

        // The keyed busy is on the line until the lookup completes.
        let snap = app.status.snapshot();
        assert!(
            snap.iter()
                .any(|s| s.key.as_deref() == Some(op_id.as_str()) && s.tone == "busy"),
            "the PR-lookup busy must be keyed by the op id while pending: {snap:?}"
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Ok(ResolvedPullRequest {
                    project,
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                    number: 42,
                    title: "Fix issue".to_string(),
                    state: "OPEN".to_string(),
                    head_ref_name: "feature/pr-42".to_string(),
                    custom_name: None,
                    review_copy: ReviewCopyConsent::default(),
                    ask_id: None,
                    project_remote: None,
                }),
                status_op_id: Some(op_id.clone()),
            })
            .expect("send PR resolution");
        app.drain_events();

        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
        assert!(!app.pending_pr_lookup_ops.contains_key(&op_id));
        let snap = app.status.snapshot();
        assert!(
            !snap
                .iter()
                .any(|s| s.key.as_deref() == Some(op_id.as_str())),
            "the PR-lookup keyed busy must be cleared on success: {snap:?}"
        );
        // The visible final is the name-prompt confirmation (an anonymous info).
        assert_eq!(
            app.status.most_recent_tui().map(|(_, m)| m),
            Some("Resolved PR #42: Fix issue. Confirm or edit the branch name.".to_string())
        );
    }

    #[test]
    fn pr_lookup_failure_clears_its_keyed_busy_and_shows_error() {
        let mut app = test_app(default_bindings());
        let project_name = app.engine.projects[0].name.clone();
        let op_id = register_pr_lookup_op(&mut app, &project_name);

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Err("gh pr view failed".into()),
                status_op_id: Some(op_id.clone()),
            })
            .expect("send PR failure");
        app.drain_events();

        assert!(!app.pending_pr_lookup_ops.contains_key(&op_id));
        let snap = app.status.snapshot();
        assert!(
            !snap
                .iter()
                .any(|s| s.key.as_deref() == Some(op_id.as_str())),
            "the PR-lookup keyed busy must be cleared on failure: {snap:?}"
        );
        assert_eq!(
            app.status.most_recent_tui(),
            Some((
                crate::statusline::StatusTone::Error,
                "gh pr view failed".to_string()
            ))
        );
    }

    #[test]
    fn resume_fallback_skipped_when_the_pty_left_readable_text() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // Spawn a process that leaves readable text on screen before exiting.
        // This simulates a real agent session that ran and then exited normally.
        let args = vec!["-c".to_string(), "seq 1 30".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn with output");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.engine
            .resume_fallback_candidates
            .insert(TabId::new(slot_tab.clone()), std::time::Instant::now());
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        // Wait for the process to produce output and exit.
        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "session to detach", |app| {
            app.engine.sessions[0].status == SessionStatus::Detached
        });

        // The PTY left readable text behind, so the provider spoke and the
        // fallback must NOT trigger. The session should be detached.
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Detached);
        assert!(
            !app.engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(&slot_tab)),
            "candidate should have been removed even when skipped"
        );
    }

    #[test]
    fn resume_fallback_triggers_when_the_run_left_nothing_readable() {
        let mut app = test_app(default_bindings());
        // Override the "codex" provider to use /bin/sh so the fallback spawn
        // works on CI where codex is not installed.
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                ..Default::default()
            },
        );
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // Spawn a process that writes only control codes and blanks before
        // exiting, the way a CLI that came up and gave up at once does. Nothing
        // readable is left on screen, so there is nothing to resume and nothing
        // to quote: the fallback triggers.
        let args = vec![
            "-c".to_string(),
            "printf '\\033[?1049h\\033[2J\\033[H  \\n\\033[?25l'".to_string(),
        ];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn silent run");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.engine
            .resume_fallback_candidates
            .insert(TabId::new(slot_tab.clone()), std::time::Instant::now());
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        // Wait for the process to produce its one line and exit.
        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "resume fallback relaunch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.status.text().contains("No prior session to resume")
        });

        // Bytes arrived but no words did, so the fallback triggers.
        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should still be present after fallback retry"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
        assert!(
            app.status.text().contains("No prior session to resume"),
            "status should inform user about fallback: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn a_pull_request_create_refused_for_a_review_copy_waits_for_the_box_before_it_is_sent_again() {
        let mut app = test_app(default_bindings());
        app.pull_request_create = Some((
            "op-9".to_string(),
            CreateAgentRequest::PullRequest {
                project: app.engine.projects[0].clone(),
                host: "github.com".to_string(),
                owner_repo: "octo/hello".to_string(),
                number: 42,
                title: "Fix".to_string(),
                state: "OPEN".to_string(),
                head_branch: "pr-head".to_string(),
                custom_name: Some("pr-head".to_string()),
                use_existing_branch: false,
                review_copy: ReviewCopyConsent::default(),
                ask_id: None,
                agents: Vec::new(),
                cloned: None,
            },
        ));
        let ask = dux_core::status_text::StatusAsk::ReviewCopy(Box::new(
            dux_core::status_text::ReviewCopyAsk {
                warned: "diverged:pr-head-review".to_string(),
                warning: vec![dux_core::prose::ProseSegment::Text(
                    "Pushes would land on the copy.".to_string(),
                )],
                request: None,
                by_flag: false,
                project_id: None,
                pull_request: None,
            },
        ));
        let refusal = |key: &str| {
            dux_core::engine::EventReaction::Status(dux_core::engine::StatusUpdate::keyed(
                key,
                dux_core::statusline::StatusTone::Error,
                dux_core::status_text::StatusText::plain("Pushes would land on the copy.")
                    .with_ask(ask.clone()),
            ))
        };

        // A question put to another create (a browser's, the command line's)
        // is not this prompt's: it shows as the refusal it is.
        app.apply_reaction(refusal("op-other"));
        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.status.most_recent_tui().is_some());

        // This create's spinner is retired by its question.
        app.status.set(
            std::time::Instant::now(),
            Some("op-9".to_string()),
            dux_core::statusline::StatusTone::Busy,
            "Creating a new agent worktree...".to_string(),
        );
        app.status.clear("op-other", None);
        app.apply_reaction(refusal("op-9"));

        // The prompt is back with the typed name, and the status line did not
        // take the sentence.
        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                review_copy: Some(question),
                focus,
                ..
            } => {
                assert_eq!(input.text, "pr-head");
                assert!(!question.agreed, "the box starts unticked");
                assert_eq!(*focus, NameNewAgentFocus::ReviewCopyCheckbox);
            }
            other => panic!("expected the name prompt with the question, got {other:?}"),
        }
        assert!(app.status.most_recent_tui().is_none());

        // Confirming with the box unticked sends nothing.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
        assert!(app.pull_request_create.is_none(), "nothing was sent");

        // Ticking it and confirming sends the agreement the warning was for.
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
        let Some((_, CreateAgentRequest::PullRequest { review_copy, .. })) =
            &app.pull_request_create
        else {
            panic!("the create was sent: {:?}", app.pull_request_create);
        };
        assert_eq!(
            *review_copy,
            dux_core::worker::ReviewCopyConsent::Warned("diverged:pr-head-review".to_string())
        );
    }

    /// Every persistence failure sentence names the project as a chip.
    #[test]
    fn project_persistence_failures_name_the_project_as_a_chip() {
        use dux_core::worker::ProjectPersistenceAction as Action;
        let app = crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project = app.engine.projects[0].clone();
        let id = project.id.clone();
        let name = project.name.clone();
        let actions = [
            Action::Add {
                project: Box::new(project),
                status_message: "added".into(),
            },
            Action::Remove {
                project_id: id.clone(),
                project_name: name.clone(),
            },
            Action::Delete {
                project_id: id.clone(),
                project_name: name.clone(),
            },
            Action::UpdateDefaultProvider {
                project_id: id.clone(),
                project_name: name.clone(),
                provider: None,
                global_default: ProviderKind::new("claude"),
            },
            Action::UpdateAutoReopen {
                project_id: id.clone(),
                project_name: name.clone(),
                auto_reopen_agents: None,
            },
            Action::UpdateStartupCommand {
                project_id: id.clone(),
                project_name: name.clone(),
                startup_command: None,
            },
            Action::ChangeEnv {
                project_id: id,
                project_name: name.clone(),
                changes: std::collections::BTreeMap::new(),
            },
        ];
        for action in actions {
            let sentence = project_persistence_failure_message(action, "disk full");
            assert_eq!(
                crate::app::test_support::chips_of(&sentence),
                std::slice::from_ref(&name),
                "{sentence:?}"
            );
        }
    }

    /// Apply a saved project change and say which project the line names.
    fn assert_saved_change_names_the_project(
        action: dux_core::worker::ProjectPersistenceAction,
        view: dux_core::engine::ProjectPersistenceView,
        said: &str,
    ) {
        let (mut app, _project) = app_with_one_project();
        app.apply_project_persistence_outcome(dux_core::engine::ProjectPersistenceOutcome {
            action,
            view,
            status_op_id: None,
        });
        assert_eq!(
            crate::app::test_support::chips_of_status_saying(&app, said),
            ["first".to_string()],
            "{said}"
        );
    }

    /// Each saved project change says which project it was as a chip.
    #[test]
    fn saved_removals_and_provider_changes_name_the_project_as_a_chip() {
        use dux_core::engine::ProjectPersistenceView as View;
        use dux_core::worker::ProjectPersistenceAction as Action;
        let cases = [
            (
                Action::Remove {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                },
                View::Removed {
                    project_name: "first".into(),
                },
                "Removed project",
            ),
            (
                Action::Delete {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                },
                View::Deleted {
                    project_name: "first".into(),
                },
                "Deleted project",
            ),
            (
                Action::UpdateDefaultProvider {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                    provider: Some(ProviderKind::new("codex")),
                    global_default: ProviderKind::new("claude"),
                },
                View::DefaultProviderUpdated {
                    project_name: "first".into(),
                    provider: Some(ProviderKind::new("codex")),
                    global_default: ProviderKind::new("claude"),
                },
                "Project provider for",
            ),
            (
                Action::UpdateDefaultProvider {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                    provider: None,
                    global_default: ProviderKind::new("claude"),
                },
                View::DefaultProviderUpdated {
                    project_name: "first".into(),
                    provider: None,
                    global_default: ProviderKind::new("claude"),
                },
                "now inherits the global default provider",
            ),
        ];
        for (action, view, said) in cases {
            assert_saved_change_names_the_project(action, view, said);
        }
    }

    /// So do the saved changes to a project's other settings.
    #[test]
    fn saved_setting_changes_name_the_project_as_a_chip() {
        use dux_core::engine::ProjectPersistenceView as View;
        use dux_core::worker::ProjectPersistenceAction as Action;
        let changes: std::collections::BTreeMap<String, Option<String>> =
            std::iter::once(("A".to_string(), Some("1".to_string()))).collect();
        let cases = [
            (
                Action::UpdateAutoReopen {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                    auto_reopen_agents: Some(false),
                },
                View::AutoReopenUpdated {
                    project_name: "first".into(),
                    auto_reopen_agents: Some(false),
                },
                "Startup auto-reopen",
            ),
            (
                Action::UpdateStartupCommand {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                    startup_command: Some("make".into()),
                },
                View::StartupCommandUpdated {
                    project_name: "first".into(),
                    startup_command: Some("make".into()),
                },
                "Startup command for project",
            ),
            (
                Action::UpdateStartupCommand {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                    startup_command: None,
                },
                View::StartupCommandUpdated {
                    project_name: "first".into(),
                    startup_command: None,
                },
                "Startup command cleared",
            ),
            (
                Action::ChangeEnv {
                    project_id: "p1".into(),
                    project_name: "first".into(),
                    changes: changes.clone(),
                },
                View::EnvUpdated {
                    project_name: "first".into(),
                    changes: changes.clone(),
                },
                "environment variable",
            ),
        ];
        for (action, view, said) in cases {
            assert_saved_change_names_the_project(action, view, said);
        }
    }

    /// The progress line while the default branch is checked out names the
    /// branch as a chip.
    #[test]
    fn the_default_branch_checkout_progress_names_the_branch_as_a_chip() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let project = app.engine.projects[0].clone();
        let op = dux_core::engine::status_op("Inspecting...").resolve_in_handler(
            |_: &crate::app::TuiCheckoutInspectOutcome| dux_core::engine::Final::clear(),
        );
        let id = op.id().to_string();
        app.pending_checkout_inspect_ops.insert(id.clone(), op);
        app.apply_dispatch_project_default_branch_checkout(project, "trunk".to_string(), Some(id));
        assert_eq!(
            crate::app::test_support::chips_of_status_saying(&app, "for the selected project"),
            ["trunk".to_string()]
        );
    }
}
