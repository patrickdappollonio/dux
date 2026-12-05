//! Turning the background web server on and off from the terminal UI, and
//! lending it the engine once per run-loop iteration.
//!
//! This is the TUI's half of the seam. The other half is a
//! [`dux_core::background_serve::BackgroundServeCompanion`] the `dux` binary
//! installs; this crate depends only on `dux-core` and never learns that a web
//! layer exists.
//!
//! The `start-web-server` flip is a different thing: it swaps the terminal UI
//! out for the server. These commands keep both up at once. Starting the flip
//! while the background server serves is refused, naming both ways forward.

use dux_core::engine::EventReaction;
use dux_core::status_text::StatusText;

use super::{
    App, BackgroundBindSettings, BackgroundServerOutcome, FocusPane, FullscreenOverlay,
    InputTarget, PendingBackgroundServerStart, PromptState, SetTailscaleModeOption,
    SetTailscaleModePrompt, TailscaleAnswerFrom, preflight_server_listeners,
};
use crate::keybindings::Action;
use crate::model::SessionSurface;
use crate::statusline::StatusTone;
use anyhow::Result;
use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use dux_core::worker::WorkerEvent;
use std::time::Instant;

/// Whether `[server] serve_while_tui` asks for the background server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServeWanted {
    /// It asks for it.
    On,
    /// It does not.
    Off,
}

/// Whether the web UI has a password set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebPassword {
    /// Browsers sign in.
    Set,
    /// Anyone who can reach it drives the agents.
    Unset,
}

impl App {
    /// Whether a listener is up right now.
    pub(crate) fn background_server_is_serving(&self) -> bool {
        self.companion
            .as_ref()
            .is_some_and(|companion| companion.is_serving())
    }

    /// Whether a core is up, the control socket's alone included: the one
    /// question that decides whether the engine is lent each iteration.
    fn companion_has_core(&self) -> bool {
        self.companion
            .as_ref()
            .is_some_and(|companion| companion.has_core())
    }

    /// Serve the control socket so a command-line client reaches this terminal
    /// UI while nothing serves the web; called before `serve_while_tui` is honoured.
    pub(crate) fn start_control_socket(&mut self) {
        if let Some(companion) = self.companion.as_mut() {
            companion.start_control_socket(&mut self.engine);
        }
    }

    /// Stop every core as the run loop ends, the control socket's included:
    /// a quit ends the process, and the flip's own core serves the socket next.
    pub(crate) fn release_companion(&mut self) {
        if let Some(companion) = self.companion.as_mut() {
            companion.release(&mut self.engine);
        }
    }

    /// Palette action: open the server log full-screen. It follows the file the
    /// background server writes, so it opens only while that server is up.
    pub(crate) fn open_server_log_viewer(&mut self) {
        if !self.background_server_is_serving() {
            let path = dux_core::logger::resolve_server_log_path(
                &self.engine.config.server,
                &self.engine.paths,
            );
            self.set_warning(format!(
                "The server log viewer follows the log of the web UI served in the background, \
                 and nothing is serving right now. Use start-background-server to serve, or read \
                 {} directly.",
                path.display()
            ));
            return;
        }
        // The file the serve itself opened, which a reload of `log_path` since
        // then has not moved.
        let Some(path) = self
            .companion
            .as_ref()
            .and_then(|companion| companion.server_log_path())
        else {
            self.set_warning(
                "The background web server is not writing a server log (it could not open one; \
                 dux.log says why), so there is nothing to follow."
                    .to_string(),
            );
            return;
        };
        self.server_log_viewer = Some(crate::server_screen::ServerLogViewer::open(
            path,
            self.engine.config.server.log_viewer_lines,
        ));
        self.sync_server_log_viewer();
        self.mark_frame_dirty();
    }

    /// Bring the open viewer up to date with what its reader has read, marking
    /// the frame when a line arrived.
    pub(crate) fn sync_server_log_viewer(&mut self) {
        let Some(viewer) = self.server_log_viewer.as_mut() else {
            return;
        };
        if viewer.sync(&self.theme) {
            self.mark_frame_dirty();
        }
    }

    /// A key while the server log viewer is open: it owns every key.
    pub(crate) fn handle_server_log_key(&mut self, key: KeyEvent) {
        let Some(viewer) = self.server_log_viewer.as_mut() else {
            return;
        };
        if viewer.handle_key(key, &self.bindings) == crate::server_screen::ServerLogKey::Close {
            self.server_log_viewer = None;
        }
    }

    /// The wheel scrolls the open viewer; every other mouse event is ignored, so
    /// nothing behind it can be clicked.
    pub(crate) fn handle_server_log_mouse(&mut self, mouse: MouseEvent) {
        let Some(viewer) = self.server_log_viewer.as_mut() else {
            return;
        };
        match mouse.kind {
            MouseEventKind::ScrollUp => viewer.scroll_by(Action::ScrollLineUp),
            MouseEventKind::ScrollDown => viewer.scroll_by(Action::ScrollLineDown),
            _ => {}
        }
    }

    /// The header chip that says a listener is up, or `None` when none is.
    ///
    /// Present whenever serving, browsers or not: the chip's first job is to be
    /// the standing "you are running a listener" signal, and a chip that only
    /// appeared once somebody connected would hide exactly the state worth knowing
    /// about. The count is the second job.
    pub(crate) fn serving_chip(&self) -> Option<String> {
        let companion = self.companion.as_ref()?;
        if !companion.is_serving() {
            return None;
        }
        Some(serving_chip_label(
            self.glyphs().serving,
            serving_port_label(&companion.urls()).as_deref(),
            companion.browsers(),
        ))
    }

    /// Lend the engine to the companion for one reaction, before this surface
    /// consumes it, so the companion sees reactions in the order they were drained.
    pub(crate) fn notify_companion(&mut self, reaction: &EventReaction) {
        if let Some(companion) = self.companion.as_mut()
            && companion.has_core()
        {
            companion.on_reaction(&mut self.engine, reaction);
        }
    }

    /// Must be taken before [`Self::notify_companion`]: the web layer's follow-ups
    /// remove the pending-op entries the verdict reads. No core up routes everything here.
    pub(crate) fn companion_routing(&self) -> CompanionRouting {
        if self.companion_has_core() {
            CompanionRouting::Serving(Box::new(self.engine.web_followup_ops()))
        } else {
            CompanionRouting::NotServing
        }
    }

    /// Hand the companion the outcomes of the maintenance sweeps this surface just
    /// ran, so browsers get the exit and close notices and the change gate they
    /// open.
    ///
    /// The sweeps have exactly one runner per process and while serving that
    /// runner is this surface, so without this lane a browser watching an agent
    /// die is told nothing until the fingerprint backstop next fires.
    ///
    /// Handed over on every iteration while serving, empty sweeps included: the
    /// companion is the one that decides an empty hand-off is nothing to do, and
    /// a caller-side skip would make "the drain reports its sweeps" a claim no
    /// test can pin.
    pub(crate) fn note_companion_maintenance(
        &mut self,
        maintenance: &dux_core::background_serve::DrainedMaintenance,
    ) {
        if let Some(companion) = self.companion.as_mut()
            && companion.has_core()
        {
            companion.note_maintenance(maintenance);
        }
    }

    /// Lend the engine to the companion once per run-loop iteration, then do this
    /// surface's own follow-up when the companion changed shared state.
    pub(crate) fn service_companion(&mut self) {
        let applies = self.engine.command_applies;
        // A web-owned follow-up ran during this iteration's drain, which can have
        // mutated the workspace (the inline project add writes `engine.projects`
        // from inside the fanout). This surface skipped its own arm for it, so
        // nothing here has rebuilt: fold it in and clear it whether or not
        // anything is serving, so the flag never survives into a later iteration.
        let followup_ran = std::mem::take(&mut self.notes.companion_followup_ran);
        // This iteration's drain has run, so an answer a retired serve sent
        // before it went has had its chance to win.
        if std::mem::replace(&mut self.tailscale_answer_from, TailscaleAnswerFrom::Serve)
            == TailscaleAnswerFrom::RetiredServesLane
        {
            self.answer_tailscale_mode_request_nobody_will_carry();
        }
        let outcome = match self.companion.as_mut() {
            Some(companion) if companion.has_core() => {
                // Tell it what this surface did BEFORE it services, so a keystroke
                // here reaches a browser on the same iteration rather than waiting
                // for the fingerprint backstop.
                companion.note_engine_activity(applies);
                companion.service(&mut self.engine)
            }
            // No core to lend the engine to, but the one a stop handed over may
            // still have finished a change this surface has to show.
            Some(companion) => {
                let handed_over = companion.take_handed_over();
                if handed_over == dux_core::background_serve::ServiceOutcome::default() {
                    return;
                }
                handed_over
            }
            None => return,
        };
        if outcome.mutated || followup_ran {
            // A browser's action changed state this surface also shows.
            self.mark_frame_dirty();
            self.refresh_after_companion_mutation();
        }
        // Statuses a command-line change raised through the serve: no browser
        // stands in for this line.
        for status in outcome.statuses {
            let mut update = dux_core::engine::StatusUpdate::info(status.message);
            update.tone = StatusTone::from_wire(&status.tone);
            update.key = status.key;
            update.sticky = status.sticky;
            self.apply_reaction(dux_core::engine::EventReaction::Status(update));
        }
        // The serve retired itself: the status line last showed the address it
        // was serving on.
        if let Some(message) = outcome.retirement {
            // Nothing serves any more, the same state a stop leaves.
            self.serving.background_wanted = false;
            if self.pending_tailscale_mode_op.is_some() {
                self.tailscale_answer_from = TailscaleAnswerFrom::RetiredServesLane;
            }
            self.status.set(
                Instant::now(),
                Some(BACKGROUND_SERVER_STATUS_KEY.to_string()),
                StatusTone::Warning,
                message,
            );
        }
    }

    /// Re-derive this surface's view state after the companion changed shared
    /// state: an agent renamed, reordered or deleted from a browser, a project
    /// added, a terminal closed.
    ///
    /// Without this the sidebar keeps showing the old name indefinitely, because
    /// nothing on this surface has any reason to rebuild: the change did not come
    /// through this surface's own event stream.
    fn refresh_after_companion_mutation(&mut self) {
        self.sync_view_state_from_config();
        // The rebuild keeps both cursors on what they were on, by id.
        self.rebuild_left_items();
        self.clamp_files_cursor();
        // The entity under the cursor may be gone. Leaving interactive input
        // pointed at a vanished agent swallows every escape key until the next
        // tick notices, so drop out of the pane the way an exit does.
        if let Some(active) = self.active_terminal_id.clone()
            && !self.engine.companion_terminals.contains_key(&active)
        {
            self.active_terminal_id = None;
            if self.input_target == InputTarget::Terminal {
                self.input_target = InputTarget::None;
            }
            self.fullscreen_overlay = FullscreenOverlay::None;
            self.session_surface = SessionSurface::Agent;
        }
        if self.selected_session().is_none()
            && matches!(self.input_target, InputTarget::Agent)
            && self.focused_surface() == SessionSurface::Agent
        {
            self.input_target = InputTarget::None;
            self.fullscreen_overlay = FullscreenOverlay::None;
            self.focus = FocusPane::Left;
        }
    }

    /// The longest this surface may block waiting for a keystroke.
    ///
    /// While the background server is on, the TUI's run loop is also the web
    /// layer's engine servicer, so this interval IS a browser's request latency.
    /// The idle 100ms poll would put a remote keystroke up to that far behind, and
    /// worst case is worse than one interval: the cap restores parity with the
    /// dedicated actor loop's own 50ms tick. Not serving, the socket-only core
    /// included, the poll stays uncapped.
    pub(crate) fn max_poll_ms(&self) -> u64 {
        if self.background_server_is_serving() {
            SERVING_POLL_CAP_MS
        } else {
            u64::MAX
        }
    }

    /// Start serving the web UI in the background when `[server]
    /// serve_while_tui` asks for it and nothing is serving yet.
    ///
    /// The one start nobody on this keyboard performed, so it passes
    /// [`BackgroundServerStart::ConfigAtStartup`] and reports as a start the
    /// config made.
    pub(crate) fn start_background_server_from_config(&mut self) {
        if self.engine.config.server.serve_while_tui && !self.background_server_is_serving() {
            self.start_background_server(BackgroundServerStart::ConfigAtStartup);
        }
    }

    /// Start serving the web UI in the background of this TUI. `trigger` decides
    /// the tone of the success outcome and whether this surface keeps what is
    /// running: see [`BackgroundServerStart`]. It travels with the status op to
    /// [`Self::apply_background_server_preflight`], where the serve comes up.
    ///
    /// The pre-flight (Tailscale detection, then an actual `TcpListener::bind` of
    /// each address) runs on a worker thread, as the flip's does: `tailscale ip`
    /// is a subprocess call and must not block the run loop. Binding before
    /// anything starts keeps a port collision to a status line with the TUI
    /// untouched.
    pub(crate) fn start_background_server(&mut self, trigger: BackgroundServerStart) {
        if let Err(refusal) = self.try_start_background_server(trigger) {
            self.say_start_refusal(refusal);
        }
    }

    fn say_start_refusal(&mut self, refusal: StartRefusal) {
        match refusal.tone {
            RefusalTone::Error => self.set_error(refusal.message),
            RefusalTone::Warning => self.set_warning(refusal.message),
        }
    }

    /// [`Self::start_background_server`], answering why it did not start
    /// instead of saying it, for a caller that has to report it elsewhere too.
    pub(crate) fn try_start_background_server(
        &mut self,
        trigger: BackgroundServerStart,
    ) -> Result<(), StartRefusal> {
        if self.companion.is_none() {
            return Err(StartRefusal::error(
                "This build of dux cannot serve the web UI in the background. Run dux server \
                 for the web UI, or the start-web-server command to hand this terminal over to \
                 it."
                .to_string(),
            ));
        }
        if self.background_server_is_serving() {
            let urls = self
                .companion
                .as_ref()
                .map_or_default(|companion| companion.urls());
            return Err(StartRefusal::warning(format!(
                "The web UI is already serving in the background on {}. Use \
                 stop-background-server to stop it.",
                join_urls(&urls)
            )));
        }
        if self.serving.background_preflight_pending {
            if self.serving.background_wanted {
                return Err(StartRefusal::warning(
                    "The background web server is already starting. Wait for it to report back."
                        .to_string(),
                ));
            }
            self.want_cancelled_start_again(trigger);
            return Ok(());
        }
        if self.serving.flip_preflight_pending || self.pending_server_flip.is_some() {
            return Err(StartRefusal::warning(
                "dux is already handing this terminal over to the web server. Wait for that to \
                 finish, or come back to the TUI and try again."
                    .to_string(),
            ));
        }

        let trust = trust_sentence(if self.engine.config.server.auth.has_password() {
            WebPassword::Set
        } else {
            WebPassword::Unset
        });
        let op = dux_core::engine::status_op(
            "Starting the web server in the background; the TUI stays right here.".to_string(),
        )
        .resolve_in_handler(move |o: &BackgroundServerOutcome| match o {
            BackgroundServerOutcome::Serving { urls, warning } => {
                let where_at = join_urls(urls);
                match trigger {
                    // Nobody asked for this one: the config did, before the user
                    // sat down. Lead with the fact and the address, and take the
                    // warning tone so the line survives the three windows a
                    // warning gets instead of the one an info does. On a single
                    // most-recent-wins line, an info here is a message the user
                    // never sees.
                    BackgroundServerStart::ConfigAtStartup => {
                        let trust = match warning {
                            Some(warning) => StatusText::from(warning),
                            None => trust.clone(),
                        };
                        dux_core::engine::Final::warning(dux_core::status_text![
                            format!(
                                "The background web server was already on and is listening on \
                                 {where_at}. "
                            ),
                            trust,
                            " Use stop-background-server to stop it."
                        ])
                    }
                    BackgroundServerStart::UserRequest => match warning {
                        Some(warning) => dux_core::engine::Final::warning(format!(
                            "The web UI is serving in the background on {where_at}, and your \
                             agents keep running here. {warning} Use stop-background-server to \
                             stop serving."
                        )),
                        None => dux_core::engine::Final::info(dux_core::status_text![
                            format!(
                                "The web UI is serving in the background on {where_at}, and \
                                 your agents keep running here. "
                            ),
                            &trust,
                            " Use stop-background-server to stop serving."
                        ]),
                    },
                }
            }
            BackgroundServerOutcome::Failed(message) => dux_core::engine::Final::error(format!(
                "{message} Nothing is serving and the TUI is untouched."
            )),
            BackgroundServerOutcome::Cancelled => dux_core::engine::Final::info(
                "Cancelled starting the web server in the background. Nothing is serving, the \
                 addresses were released, and config.toml is untouched. Use \
                 start-background-server to try again."
                    .to_string(),
            ),
        });
        let pending = self.engine.begin_status_op(&op);
        self.apply_reaction(EventReaction::Status(pending));
        let bound_with = self.spawn_background_server_preflight();
        self.pending_background_server_start = Some(PendingBackgroundServerStart {
            op,
            trigger,
            bound_with,
        });
        self.serving.background_wanted = true;
        Ok(())
    }

    /// A cancelled start whose bind is still on its worker thread, asked for
    /// again: it is wanted back, so the pre-flight that lands serves after all,
    /// and its busy (written over by the cancel's line) shows again.
    fn want_cancelled_start_again(&mut self, trigger: BackgroundServerStart) {
        self.serving.background_wanted = true;
        if let Some(pending) = self.pending_background_server_start.as_mut() {
            pending.trigger = trigger;
            let status = self.engine.begin_status_op(&pending.op);
            self.apply_reaction(EventReaction::Status(status));
        }
    }

    /// Run the bind pre-flight on a worker thread, reporting back through
    /// [`WorkerEvent::BackgroundServerPreflightReady`].
    ///
    /// Shares `preflight_server_listeners` with the flip: the two modes bind the
    /// same LOCAL MODE addresses (loopback plus the machine's Tailscale address),
    /// and neither ever reads the configurable `[server] host`, so neither can
    /// open a public listener.
    pub(crate) fn spawn_background_server_preflight(&mut self) -> BackgroundBindSettings {
        let bound_with = self.background_bind_settings();
        let BackgroundBindSettings { port, tailscale } = bound_with;
        self.serving.background_preflight_pending = true;
        let tx = self.engine.worker_tx.clone();
        std::thread::spawn(move || {
            let (tailscale_ip, detect_warning) = if tailscale.wants_tailscale() {
                match dux_core::tailscale::detect_ip() {
                    Ok(ip) => (Some(ip), None),
                    Err(reason) => (
                        None,
                        Some(dux_core::tailscale::undetected_warning(
                            tailscale, &reason, "loopback",
                        )),
                    ),
                }
            } else {
                (None, None)
            };
            let event = match preflight_server_listeners(port, tailscale_ip) {
                Ok((listeners, urls, bind_warnings)) => {
                    let startup = dux_core::serve_log::StartupNotes {
                        warnings: detect_warning.iter().cloned().collect(),
                        bind_warnings: bind_warnings.clone(),
                        tailscale_detected: tailscale_ip.is_some(),
                    };
                    WorkerEvent::BackgroundServerPreflightReady {
                        result: Ok((listeners, urls)),
                        warning: super::sessions::combine_flip_warnings(
                            detect_warning,
                            bind_warnings,
                        ),
                        startup,
                    }
                }
                // A required (loopback) bind failed: surface the error. The
                // detection warning is moot because nothing is going to serve.
                Err(err) => WorkerEvent::BackgroundServerPreflightReady {
                    result: Err(format!("{err:#}")),
                    warning: detect_warning,
                    startup: dux_core::serve_log::StartupNotes::default(),
                },
            };
            let _ = tx.send(event);
        });
        bound_with
    }

    /// The settings a bind pre-flight spawned now would read.
    fn background_bind_settings(&self) -> BackgroundBindSettings {
        BackgroundBindSettings {
            port: self.engine.config.server.port,
            tailscale: self.engine.config.server.tailscale_mode(),
        }
    }

    /// Adopt the pre-flight's listeners and hand them to the companion. For a
    /// start somebody at this keyboard asked for, the companion is asked to
    /// claim every running pty before its listeners accept a connection.
    pub(crate) fn apply_background_server_preflight(
        &mut self,
        result: Result<(Vec<std::net::TcpListener>, Vec<String>), String>,
        warning: Option<String>,
        startup: dux_core::serve_log::StartupNotes,
    ) {
        self.serving.background_preflight_pending = false;
        // The user changed their mind while the bind was on its worker thread: a
        // stop command, or a reload that turned the setting off. Starting now
        // would serve a listener nobody wants and, worse, PERSIST
        // `serve_while_tui = true` over the value they just chose. Drop the bound
        // listeners (which releases the addresses), say so, and write nothing.
        if !self.serving.background_wanted {
            drop(result);
            self.note_reload_serve_change_done(None);
            if let Some(PendingBackgroundServerStart { op, .. }) =
                self.pending_background_server_start.take()
            {
                self.apply_reaction(
                    op.resolve(&BackgroundServerOutcome::Cancelled)
                        .into_reaction(),
                );
            }
            return;
        }
        // The config moved past the settings this bind was made with (a reload
        // that wanted the listener again having also changed the port or the
        // Tailscale mode): serving it would ignore what the user just chose, so
        // its listeners are let go and the bind runs again on what is current.
        let current = self.background_bind_settings();
        if self
            .pending_background_server_start
            .as_ref()
            .is_some_and(|pending| pending.bound_with != current)
        {
            drop(result);
            let bound_with = self.spawn_background_server_preflight();
            if let Some(pending) = self.pending_background_server_start.as_mut() {
                pending.bound_with = bound_with;
            }
            return;
        }
        let pending = self.pending_background_server_start.take();
        let claim_before_serving =
            pending.as_ref().map(|start| start.trigger) == Some(BackgroundServerStart::UserRequest);
        let outcome = match result {
            Ok((listeners, urls)) => match self.companion.as_mut() {
                Some(companion) => {
                    match companion.start(
                        &mut self.engine,
                        listeners,
                        urls.clone(),
                        if claim_before_serving {
                            dux_core::background_serve::ServeClaims::UndrivenPtys
                        } else {
                            dux_core::background_serve::ServeClaims::Nothing
                        },
                        startup,
                    ) {
                        Ok(urls) => {
                            // The serve claimed every running pty for this surface
                            // before it accepted a connection. A claim transfers a
                            // pty, so forget the geometry last sent, exactly as a
                            // launch's claim does: a child something else
                            // re-gridded would otherwise keep that grid.
                            if claim_before_serving {
                                self.forget_sent_pty_sizes();
                            }
                            // Persist the choice, so a restart comes up the way the
                            // user left it. Lazy rather than eager: nothing is
                            // half-done if the write lands late, because the serve
                            // is already up and the setting only decides startup.
                            self.engine.config.server.serve_while_tui = true;
                            self.engine
                                .config_writer
                                .save_lazy(self.engine.config.clone());
                            BackgroundServerOutcome::Serving { urls, warning }
                        }
                        Err(message) => BackgroundServerOutcome::Failed(message),
                    }
                }
                // The listeners drop here, releasing the ports.
                None => BackgroundServerOutcome::Failed(
                    "This build of dux cannot serve the web UI in the background.".to_string(),
                ),
            },
            Err(message) => BackgroundServerOutcome::Failed(message),
        };
        // A start that failed leaves nothing wanted, so a later stop does not
        // report on a listener that never came up.
        self.serving.background_wanted = self.background_server_is_serving();
        let problem = match &outcome {
            BackgroundServerOutcome::Failed(message) => Some(format!(
                "The background web server could not be started: {}",
                sentence(message)
            )),
            _ => None,
        };
        if let Some(PendingBackgroundServerStart { op, .. }) = pending {
            self.apply_reaction(op.resolve(&outcome).into_reaction());
        }
        self.note_reload_serve_change_done(problem);
    }

    /// Palette action: stop the background web server, leaving every agent
    /// running.
    pub(crate) fn stop_background_server(&mut self) {
        // A start whose bind pre-flight is still on its worker thread is not
        // serving yet, so it cannot be stopped: it is CANCELLED. Clearing the
        // wanted flag is what the pre-flight's apply consults when it lands, and
        // config is deliberately left alone, because the start never got as far as
        // writing it.
        if !self.background_server_is_serving() && self.serving.background_preflight_pending {
            self.serving.background_wanted = false;
            self.set_info(
                "Cancelling the background web server start that is still binding its addresses. \
                 Nothing will serve and config.toml is untouched."
                    .to_string(),
            );
            return;
        }
        if !self.background_server_is_serving() {
            self.set_warning(
                "The web UI is not serving in the background right now. Use \
                 start-background-server to start it."
                    .to_string(),
            );
            return;
        }
        self.stop_background_server_quietly();
        // Persist the choice so a restart does not bring back a listener the user
        // just turned off.
        self.engine.config.server.serve_while_tui = false;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.set_info(
            "Stopped serving the web UI. Your agents and terminals are untouched and still \
             running here; browsers that were connected will report the connection closed. Use \
             start-background-server to serve again."
                .to_string(),
        );
    }

    /// A mode request queued on a serve runtime that is gone (stopped here, or
    /// retired on its own) has nobody left to answer it, so answer it as not
    /// serving rather than leaving its busy for the leak guard to expire and
    /// the reload that made it holding every later one.
    fn answer_tailscale_mode_request_nobody_will_carry(&mut self) {
        if let Some(pending) = self.pending_tailscale_mode_op.take() {
            self.apply_reaction(
                pending
                    .resolve(&dux_core::config::TailscaleModeOutcome::NotServing)
                    .into_reaction(),
            );
            let mode = self.engine.config.server.tailscale_mode();
            self.note_reload_tailscale_change_done(
                mode,
                dux_core::config::TailscaleModeOutcome::NotServing,
            );
        }
    }

    /// Stop serving without saying anything and without touching config. The
    /// shared half of the palette command, the config-reload transition and the
    /// quit path.
    pub(crate) fn stop_background_server_quietly(&mut self) {
        self.let_go_of_serving();
        if let Some(companion) = self.companion.as_mut()
            && companion.is_serving()
        {
            companion.stop(&mut self.engine);
        }
    }

    /// Leaving the run loop (a quit or the flip): let go of serving as
    /// [`Self::stop_background_server_quietly`] does, then release every core
    /// at once. Stopping the serve first would start a control-socket core
    /// only for the release to stop it again.
    pub(crate) fn release_serving_on_exit(&mut self) {
        self.let_go_of_serving();
        self.release_companion();
    }

    /// What every stop of the serve does before the listener goes.
    fn let_go_of_serving(&mut self) {
        // Runtime intent, not the saved setting: quitting stops the listener
        // without deciding anything about next time, and that distinction lives in
        // config, which this deliberately does not touch.
        self.serving.background_wanted = false;
        self.answer_tailscale_mode_request_nobody_will_carry();
        // Let go of every pty this surface is driving FIRST, while the serve's
        // buses are still up to carry the news. After the stop there is nothing
        // left to announce on, and every browser watching one of those ptys would
        // keep showing a take-over card naming a terminal that stopped serving.
        self.release_owned_ptys();
    }

    /// Palette action: open the `[server] tailscale` picker.
    ///
    /// The command always exists, whether or not anything is serving: with no
    /// listener up it saves the choice for next time, and the picker's footer
    /// says which of the two is about to happen.
    pub(crate) fn open_set_tailscale_mode_prompt(&mut self) {
        use dux_core::config::TailscaleMode;
        let current = self.engine.config.server.tailscale_mode();
        let options = [TailscaleMode::Auto, TailscaleMode::Yes, TailscaleMode::No]
            .into_iter()
            .map(|mode| SetTailscaleModeOption {
                mode,
                is_current: mode == current,
            })
            .collect::<Vec<_>>();
        let selected = options
            .iter()
            .position(|option| option.is_current)
            .unwrap_or(0);
        let serving = self.background_server_is_serving();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::SetTailscaleMode(SetTailscaleModePrompt {
            current,
            options,
            selected,
            serving,
        });
        self.set_prompt_hint(if serving {
            "Choose whether dux binds your Tailscale address. The choice is saved to config.toml \
             and applied to the listener that is serving right now."
                .to_string()
        } else {
            "Choose whether dux binds your Tailscale address. Nothing is serving, so the choice \
             is saved to config.toml and applies the next time a listener starts."
                .to_string()
        });
    }

    /// Confirm the picker: save the mode and, when something is serving, move the
    /// listener to match.
    pub(crate) fn apply_set_tailscale_mode(&mut self) {
        let picked = match &self.prompt {
            PromptState::SetTailscaleMode(prompt) => {
                prompt.options.get(prompt.selected).map(|o| o.mode)
            }
            _ => return,
        };
        self.prompt = PromptState::None;
        // The picker's instruction goes with the picker, so the outcome below
        // takes the line rather than queueing behind it.
        self.clear_prompt_hint();
        let Some(mode) = picked else {
            self.set_error("Choose a Tailscale mode first.".to_string());
            return;
        };
        self.save_and_apply_tailscale_mode(mode);
    }

    /// Save `[server] tailscale` and apply it to whatever is serving.
    ///
    /// The write happens either way and FIRST, so the choice survives whatever
    /// the listener does with it. Lazy rather than eager, matching the sibling
    /// server preferences: the serve has already acted by the time the file
    /// lands, and the saved value only decides what the next run does.
    pub(crate) fn save_and_apply_tailscale_mode(&mut self, mode: dux_core::config::TailscaleMode) {
        self.engine.config.server.tailscale = mode.as_str().to_string();
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&EventReaction::SettingsChanged);
        if self.background_server_is_serving() {
            self.ask_companion_for_tailscale_mode(mode);
            return;
        }
        // Nothing is serving, so there is no second half. The flip's status
        // screen has no palette, so a flip in progress cannot reach this at all;
        // the web Preferences row is the way to change the mode from there.
        let report = dux_core::config::TailscaleModeOutcome::NotServing.report(mode);
        self.set_info(report.message);
    }

    /// Ask the background server to apply `mode` and open the status op its
    /// outcome resolves.
    ///
    /// Fire and forget on purpose: applying `yes` runs a bounded address
    /// detection, and this runs on the terminal UI's run loop, which is also the
    /// serve's engine servicer. The answer arrives as
    /// [`WorkerEvent::TailscaleModeApplied`].
    pub(crate) fn ask_companion_for_tailscale_mode(
        &mut self,
        mode: dux_core::config::TailscaleMode,
    ) {
        // A request already in flight is superseded by this one, and the serve
        // loop answers it as such. Resolve the op it is holding now rather than
        // dropping it, or its busy would sit open until the leak guard expires it.
        // That also settles a request a retired serve still owed an answer for.
        self.tailscale_answer_from = TailscaleAnswerFrom::Serve;
        if let Some(previous) = self.pending_tailscale_mode_op.take() {
            self.apply_reaction(
                previous
                    .resolve(&dux_core::config::TailscaleModeOutcome::Superseded)
                    .into_reaction(),
            );
        }
        let op = dux_core::engine::status_op(format!(
            "Applying [server] tailscale = \"{}\" to the running listener…",
            mode.as_str()
        ))
        .resolve_in_handler(move |outcome: &dux_core::config::TailscaleModeOutcome| {
            let report = outcome.report(mode);
            if report.warning {
                dux_core::engine::Final::warning(report.message)
            } else {
                dux_core::engine::Final::info(report.message)
            }
        });
        let pending = self.engine.begin_status_op(&op);
        self.apply_reaction(EventReaction::Status(pending));
        self.pending_tailscale_mode_op = Some(op);
        // With nothing serving there is no serve to answer, so the answer is
        // given here rather than leaving the busy for the leak guard.
        if !self.background_server_is_serving() {
            self.apply_tailscale_mode_outcome(
                mode,
                dux_core::config::TailscaleModeOutcome::NotServing,
            );
            return;
        }
        if let Some(companion) = self.companion.as_mut() {
            companion.set_tailscale_mode(&self.engine, mode);
        }
    }

    /// Resolve the pending status op with what the serve actually did.
    pub(crate) fn apply_tailscale_mode_outcome(
        &mut self,
        mode: dux_core::config::TailscaleMode,
        outcome: dux_core::config::TailscaleModeOutcome,
    ) {
        self.note_reload_tailscale_change_done(mode, outcome);
        if let Some(op) = self.pending_tailscale_mode_op.take() {
            self.apply_reaction(op.resolve(&outcome).into_reaction());
        } else {
            // No op waiting: the serve answered a request this surface no longer
            // remembers (a stop and start across it, say). Say it anyway rather
            // than swallowing a listener change nobody asked about, and say it on
            // the lane both surfaces drain: with nobody waiting on it this is a
            // fact about the process rather than an answer owed to this screen,
            // and a browser reaching dux over the tailnet is as affected as the
            // terminal in front of it.
            let report = outcome.report(mode);
            let tone = if report.warning {
                dux_core::statusline::StatusTone::Warning
            } else {
                dux_core::statusline::StatusTone::Info
            };
            self.engine
                .post_status(dux_core::engine::StatusUpdate::keyed(
                    dux_core::tailscale::MODE_CHANGE_STATUS_KEY,
                    tone,
                    report.message,
                ));
        }
    }

    /// A reload started (or cancelled) a background-server bind that ends when
    /// its pre-flight lands. Counted once however many reloads ask.
    fn note_reload_serve_change_started(&mut self) {
        if !self.reload_listener_changes.serve {
            self.reload_listener_changes.serve = true;
            self.engine.operations.listener_change_started();
        }
    }

    /// The bind a reload set off ended, with `problem` saying how when it did
    /// not work. Nothing if no reload set one off.
    fn note_reload_serve_change_done(&mut self, problem: Option<String>) {
        if std::mem::take(&mut self.reload_listener_changes.serve) {
            self.engine
                .operations
                .listener_change_done(problem, std::time::Instant::now());
        }
    }

    /// The serve answered (or can no longer answer) the Tailscale mode request
    /// a reload made. Nothing if no reload made one.
    fn note_reload_tailscale_change_done(
        &mut self,
        mode: dux_core::config::TailscaleMode,
        outcome: dux_core::config::TailscaleModeOutcome,
    ) {
        if std::mem::take(&mut self.reload_listener_changes.tailscale) {
            let problem = outcome
                .failed()
                .then(|| String::from(outcome.report(mode).message));
            self.engine
                .operations
                .listener_change_done(problem, std::time::Instant::now());
        }
    }

    /// [`Self::ask_companion_for_tailscale_mode`] for a reload that changed
    /// the mode: the reload is not over until the serve has answered.
    pub(crate) fn ask_companion_for_tailscale_mode_for_reload(
        &mut self,
        mode: dux_core::config::TailscaleMode,
    ) {
        if !self.reload_listener_changes.tailscale {
            self.reload_listener_changes.tailscale = true;
            self.engine.operations.listener_change_started();
        }
        self.ask_companion_for_tailscale_mode(mode);
    }

    /// Honor an `[server] serve_while_tui` change that arrived through a config
    /// reload, in both directions.
    ///
    /// The setting is the startup default AND a live switch, so a reload that
    /// flips it has to act rather than wait for the next start: a user who edits
    /// the file to turn the listener off has asked for the listener to go away.
    pub(crate) fn apply_serve_while_tui_setting(&mut self, wanted: ServeWanted) {
        // A wanted start still in its bind pre-flight counts as on: otherwise a reload
        // that turns the setting off looks like it has nothing to do, and the
        // pre-flight lands afterwards and starts serving anyway.
        // A cancelled one, still binding, counts as off, so turning the setting
        // back on wants it again.
        let on = self.background_server_is_serving()
            || (self.serving.background_preflight_pending && self.serving.background_wanted);
        match (on, (wanted == ServeWanted::On)) {
            // A user request, not the startup autostart: a reload turning it on
            // is a live act and reports like the palette command.
            (false, true) => {
                match self.try_start_background_server(BackgroundServerStart::UserRequest) {
                    Ok(()) => self.note_reload_serve_change_started(),
                    Err(refusal) => {
                        self.engine.operations.listener_change_failed(format!(
                            "The background web server was not started: {}",
                            sentence(&refusal.message)
                        ));
                        self.say_start_refusal(refusal);
                    }
                }
            }
            (true, false) => {
                // A start still binding is cancelled, not stopped: it ends when
                // the bind lands and finds nobody wants it.
                if !self.background_server_is_serving() {
                    self.note_reload_serve_change_started();
                }
                self.stop_background_server();
            }
            // Already where the config asks for. Nothing to say: a reload that
            // did not change this should not report on it.
            (true, true) | (false, false) => {}
        }
    }
}

/// Why the background server was not started, and how loudly to say so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StartRefusal {
    pub(crate) message: String,
    pub(crate) tone: RefusalTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalTone {
    Error,
    Warning,
}

impl StartRefusal {
    fn error(message: String) -> Self {
        Self {
            message,
            tone: RefusalTone::Error,
        }
    }

    fn warning(message: String) -> Self {
        Self {
            message,
            tone: RefusalTone::Warning,
        }
    }
}

/// The listener changes a config reload set off that have not ended yet; the
/// reload is not finished until they have.
#[derive(Debug, Default)]
pub(crate) struct ReloadListenerChanges {
    /// A background-server start (or the cancelling of one) is binding.
    serve: bool,
    /// A Tailscale mode change is waiting on the serve's answer.
    tailscale: bool,
}

/// A sentence ending in exactly one full stop.
fn sentence(text: &str) -> String {
    format!("{}.", text.trim().trim_end_matches('.'))
}

/// What asked for the background server to start.
///
/// This decides two things about a start that succeeds, and nothing about one
/// that fails or is cancelled, which reads the same whoever asked.
///
/// The tone of the outcome. The startup autostart is the one start nobody
/// performed, so its outcome takes the warning tone, which holds the
/// most-recent-wins status line longer than an info would; an info at boot clears
/// before the user has sat down to read that a listener came up.
///
/// And which ptys this surface keeps. A `UserRequest` claims every agent tab and
/// terminal running when the serve comes up, before its listeners accept any
/// connection, so no browser tab already reconnecting can get in first: until
/// then this surface was the only one that could drive any of them, and the user
/// was typing into one a second earlier, so leaving them free would cover every
/// pane with `Running in the background` before any browser exists. The startup
/// autostart claims nothing, like the auto-reopen sweep that runs beside it, so
/// a browser can pick any of it up. Neither claim steals from another device.
///
/// A reload that flips the setting to true is a `UserRequest`: editing the file is
/// an act the user has just taken, and they are looking at the screen when it
/// lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackgroundServerStart {
    /// `[server] serve_while_tui = true` at startup, before anybody touched
    /// anything. Claims nothing.
    ConfigAtStartup,
    /// The palette command, or a config reload that turned the setting on.
    /// Claims every pty running when the serve comes up.
    UserRequest,
}

/// The verdict source for one drained batch's origin routing.
///
/// A snapshot rather than a live read, because the web layer's follow-ups consume
/// the pending-op entries the verdict depends on and they run first. See
/// [`dux_core::engine::WebFollowupOps`].
pub(crate) enum CompanionRouting {
    /// Nothing is serving, so every reaction belongs to this surface. Also the
    /// answer when the engine's web pending-op maps still hold entries from a flip
    /// that came back: the serve is over, the ops are not, and skipping then would
    /// leave a reaction nobody handles at all.
    NotServing,
    /// Serving: route against the ids that were in flight when the batch was
    /// drained.
    Serving(Box<dux_core::engine::WebFollowupOps>),
}

impl CompanionRouting {
    /// Whether the companion owns the follow-up for `reaction`, so this surface
    /// must skip its own arm for it.
    pub(crate) fn companion_owns(&self, reaction: &EventReaction) -> bool {
        match self {
            Self::NotServing => false,
            Self::Serving(ops) => {
                matches!(ops.owner_of(reaction), dux_core::engine::FollowupOwner::Web)
            }
        }
    }
}

/// The status key the background server's own lifecycle messages ride on, so a
/// self-retirement replaces whatever the last one said instead of queueing behind
/// it.
pub(crate) const BACKGROUND_SERVER_STATUS_KEY: &str = "background-server";

/// The poll-interval cap while the background server is on, in milliseconds.
///
/// A web request waits for the TUI's next loop iteration, so this interval is the
/// browser's added latency. 33ms is the cadence the TUI already polls at while a
/// row animates, so it is a proven-comfortable floor rather than a new number,
/// and it is under the dedicated actor loop's own 50ms tick.
pub(crate) const SERVING_POLL_CAP_MS: u64 = 33;

/// The port a serve is reachable on, rendered for the header chip as ":8080".
///
/// The port rather than a whole address, because every leg of a serve is on the
/// same one and a header crumb has no room for two addresses. Read back from the
/// URLs the serve reported rather than from config, so an ephemeral port is
/// reported as what was actually bound. `None` when no URL carries a port, which
/// leaves the chip saying "serving" and nothing it cannot back up.
fn serving_port_label(urls: &[String]) -> Option<String> {
    // Every leg of a serve is on the same port, so the first URL that carries a
    // readable one answers for all of them. Searching rather than taking the first
    // URL only: if one ever arrives without a port, the answer is the port the
    // others agree on, not silence.
    urls.iter().find_map(|url| {
        let port = url.rsplit_once(':').map(|(_, port)| port)?;
        let port = port.trim_end_matches('/');
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(format!(":{port}"))
    })
}

/// The serving chip's text: where it is serving, and how many browsers are on it.
///
/// Browsers, not tabs: every tab of one browser profile counts once, and a private
/// window or a second browser counts again. Zero says only that a listener exists,
/// because "0 browsers" is a number nobody needs and the chip is already carrying
/// that fact by being there at all.
fn serving_chip_label(glyph: &str, port: Option<&str>, browsers: usize) -> String {
    let where_at = match port {
        Some(port) => format!("serving {port}"),
        None => "serving".to_string(),
    };
    if browsers == 0 {
        format!("{glyph} {where_at}")
    } else {
        format!(
            "{glyph} {where_at} · {}",
            dux_core::text::count_of(browsers, "browser")
        )
    }
}

/// Render a serve's addresses for a status line. Comma-separated, because there
/// are at most two of them (loopback and the Tailscale leg).
fn join_urls(urls: &[String]) -> String {
    if urls.is_empty() {
        // Should not happen (a serve without an address is not a serve), but a
        // status line saying nothing is worse than one saying it does not know.
        return "an address dux could not read back".to_string();
    }
    urls.join(", ")
}

/// What a background serve's start says about who gets in: the password when
/// one is set, the risk when none is.
fn trust_sentence(password: WebPassword) -> StatusText {
    if password == WebPassword::Set {
        "Browsers sign in with the web password ([server.auth] require decides who is asked)."
            .into()
    } else {
        dux_core::status_text![
            "No password is set, so anyone who can reach it drives your agents; set one with ",
            q(dux_core::config_auth::SET_PASSWORD_COMMAND),
            ", or keep it on a network you trust."
        ]
    }
}

#[cfg(test)]
pub(crate) mod tests {

    #[test]
    fn the_trust_sentence_names_the_password_or_its_absence() {
        assert!(super::trust_sentence(WebPassword::Set).contains("sign in with the web password"));
        let open = super::trust_sentence(WebPassword::Unset);
        assert!(open.contains("No password is set"), "{open}");
        // The command is quoted on the status line and a chip on the web,
        // never between backticks, which neither renders.
        assert!(!open.contains('`'), "{open}");
        assert!(
            open.contains("\"dux config set server.auth.password\""),
            "{open}"
        );
        assert!(
            open.segments().expect("built from parts").contains(
                &dux_core::prose::ProseSegment::Name {
                    name: "dux config set server.auth.password".to_string(),
                    quoted: true,
                }
            ),
            "{open:?}"
        );
    }
    use std::sync::{Arc, Mutex};

    use dux_core::background_serve::{
        BackgroundServeCompanion, DrainedMaintenance, PtyOwnershipEvent, ServiceOutcome,
        TuiOwnership,
    };
    use dux_core::engine::EventReaction;

    use super::super::test_support::{default_bindings, test_app};
    use super::*;
    use dux_core::engine::Engine;
    use dux_core::ids::{TabId, TabIdRef};
    use dux_core::worker::ReviewCopyConsent;
    use std::collections::BTreeMap;
    use std::time::Duration;

    /// What a [`FakeCompanion`] saw and what it was told to do, shared with the
    /// test because the App owns the companion behind a trait object.
    #[derive(Default)]
    pub(crate) struct Recorded {
        /// One entry per reaction the seam handed over, by variant name.
        reactions: Vec<String>,
        /// The apply counts the seam reported.
        activity: Vec<u64>,
        /// What the next `service` call answers.
        mutated_next: bool,
        /// How many times `service` was called.
        serviced: usize,
        /// A change to make to the engine the next time `service` runs, so a
        /// test can stand in for a browser deleting or reordering an agent.
        change_in_service: Option<EngineChange>,
        /// The same, made the next time a reaction is handed over, standing in
        /// for a follow-up the fanout runs (a browser's delete finishing).
        change_in_fanout: Option<EngineChange>,
        /// Turn `ui.show_changes_pane` off in the engine's config the next time
        /// `service` runs, standing in for a browser saving that preference.
        hide_changes_pane: bool,
        /// What the next `service` call reports as a self-retirement, standing in
        /// for a required listener dying.
        retirement_next: Option<String>,
        /// What the next `service` call hands over as statuses raised for every
        /// surface, standing in for a command-line change it served.
        statuses_next: Vec<dux_core::wire::WireStatus>,
        /// What the companion's last hand-over left to report, standing in for
        /// a command-line change the stopped core finished.
        handed_over: ServiceOutcome,
        /// One entry per maintenance hand-off the seam made.
        maintenance: Vec<DrainedMaintenance>,
        /// Stand in for the REAL fanout's side effects: its `drive_*` follow-ups
        /// take their pending op out of the engine's web map to resolve it, and
        /// the add-project one performs the add inline while it is in there. Both
        /// happen BEFORE this surface applies the reaction, which is exactly the
        /// window the ownership snapshot exists to survive.
        fanout_consumes_ops: bool,
        /// The clones the fanout's clone follow-up finished, by op id.
        clones_driven: Vec<String>,
        /// The clone keys it dismissed, one per clone it handed to an agent
        /// create.
        clone_handed_off: Vec<String>,
        /// Every ownership fact the seam published, in order, standing in for the
        /// `pty.owner` and grid broadcasts a real serve would have emitted.
        pub(crate) published: Vec<PtyOwnershipEvent>,
        /// Every live Tailscale mode the seam was asked for, in order.
        pub(crate) tailscale_modes: Vec<dux_core::config::TailscaleMode>,
        /// How many browsers the serve says are connected, standing in for the
        /// connection registry's own count.
        pub(crate) browsers: usize,
        /// One entry per `[server]` section the seam was handed after an applied
        /// reload, standing in for the live limits a real serve would store.
        pub(crate) config_applied: Vec<dux_core::config::ServerConfig>,
        /// The startup notes each start was handed.
        pub(crate) started_with: Vec<dux_core::serve_log::StartupNotes>,
        /// The log file the serve says it opened, standing in for the one the
        /// real serve holds.
        pub(crate) server_log_path: Option<std::path::PathBuf>,
    }

    /// A change another surface makes to the shared engine.
    pub(crate) type EngineChange = Box<dyn FnOnce(&mut Engine) + Send>;

    /// A companion that records instead of serving. Serving is a real socket and a
    /// real runtime; none of that is what these tests are about.
    pub(crate) struct FakeCompanion {
        serving: bool,
        /// A core that serves only the control socket, with nothing served on
        /// the web: the plain terminal UI's.
        control_core: bool,
        recorded: Arc<Mutex<Recorded>>,
        /// A REAL ownership registry, because the gate's whole job is to obey one
        /// and a fake verdict would test nothing. Shared with the test so it can
        /// stand in for a browser connection claiming a pty.
        ownership: TuiOwnership,
    }

    impl FakeCompanion {
        pub(crate) fn serving() -> (Box<Self>, Arc<Mutex<Recorded>>) {
            let (companion, recorded, _ownership) = Self::serving_with_ownership();
            (companion, recorded)
        }

        /// The same companion, handing back its ownership seat so a test can act
        /// as the other device in the registry.
        pub(crate) fn serving_with_ownership() -> (Box<Self>, Arc<Mutex<Recorded>>, TuiOwnership) {
            let recorded = Arc::new(Mutex::new(Recorded::default()));
            let ownership =
                TuiOwnership::seat(Arc::new(dux_core::pty_owners::PtySizeOwners::default()));
            (
                Box::new(Self {
                    serving: true,
                    control_core: false,
                    recorded: Arc::clone(&recorded),
                    ownership: ownership.clone(),
                }),
                recorded,
                ownership,
            )
        }
    }

    impl BackgroundServeCompanion for FakeCompanion {
        fn on_reaction(&mut self, engine: &mut Engine, reaction: &EventReaction) {
            let mut recorded = self.recorded.lock().expect("not poisoned");
            recorded.reactions.push(reaction_kind(reaction).to_string());
            if let Some(change) = recorded.change_in_fanout.take() {
                change(engine);
            }
            if !recorded.fanout_consumes_ops {
                return;
            }
            // The clone follow-up is the real one, run where the real fanout
            // runs it: only for a clone the routing gives the web.
            if matches!(
                engine.followup_owner(reaction),
                dux_core::engine::FollowupOwner::Web
            ) {
                if let EventReaction::AddProjectAfterClone(done) = reaction {
                    recorded.clones_driven.extend(done.status_op_id.clone());
                }
                let followup = engine.drive_clone_followup(reaction);
                recorded.clone_handed_off.extend(followup.clear_keys);
            }
            // What the real `drive_pr_lookup_followup` / `finish_web_project_add`
            // do: resolve their keyed op, which means REMOVING it from the map the
            // routing reads, and (for the add) write the project inline.
            engine.pending_web_pr_lookup_ops.clear();
            engine.pending_web_checkout_ops.clear();
            engine.pending_web_add_project_ops.clear();
            if matches!(
                reaction,
                EventReaction::AddProjectAfterBranchCheckout { .. }
                    | EventReaction::AddProjectAfterInitialCommit { .. }
            ) {
                engine.projects.push(sample_project(
                    "added-by-a-browser",
                    "/tmp/added-by-a-browser",
                ));
            }
        }

        fn service(&mut self, engine: &mut Engine) -> ServiceOutcome {
            let mut recorded = self.recorded.lock().expect("not poisoned");
            recorded.serviced += 1;
            if let Some(change) = recorded.change_in_service.take() {
                change(engine);
            }
            if std::mem::take(&mut recorded.hide_changes_pane) {
                engine.config.ui.show_changes_pane = false;
            }
            ServiceOutcome {
                mutated: recorded.mutated_next,
                stopped: false,
                retirement: recorded.retirement_next.take(),
                statuses: std::mem::take(&mut recorded.statuses_next),
            }
        }

        fn take_handed_over(&mut self) -> ServiceOutcome {
            std::mem::take(&mut self.recorded.lock().expect("not poisoned").handed_over)
        }

        fn note_maintenance(&mut self, maintenance: &DrainedMaintenance) {
            self.recorded
                .lock()
                .expect("not poisoned")
                .maintenance
                .push(maintenance.clone());
        }

        fn note_engine_activity(&mut self, command_applies: u64) {
            self.recorded
                .lock()
                .expect("not poisoned")
                .activity
                .push(command_applies);
        }

        fn note_config_applied(&mut self, config: &dux_core::config::Config) {
            self.recorded
                .lock()
                .expect("not poisoned")
                .config_applied
                .push(config.server.clone());
        }

        fn is_serving(&self) -> bool {
            self.serving
        }

        fn has_core(&self) -> bool {
            self.serving || self.control_core
        }

        fn start_control_socket(&mut self, _engine: &mut Engine) {
            self.control_core = true;
        }

        fn release(&mut self, _engine: &mut Engine) {
            self.serving = false;
            self.control_core = false;
        }

        fn urls(&self) -> Vec<String> {
            vec!["http://127.0.0.1:8080".to_string()]
        }

        fn browsers(&self) -> usize {
            if !self.serving {
                return 0;
            }
            self.recorded.lock().expect("not poisoned").browsers
        }

        fn server_log_path(&self) -> Option<std::path::PathBuf> {
            if !self.serving {
                return None;
            }
            self.recorded
                .lock()
                .expect("not poisoned")
                .server_log_path
                .clone()
        }

        fn start(
            &mut self,
            engine: &mut Engine,
            _listeners: Vec<std::net::TcpListener>,
            _urls: Vec<String>,
            claims: dux_core::background_serve::ServeClaims,
            startup: dux_core::serve_log::StartupNotes,
        ) -> Result<Vec<String>, String> {
            self.recorded
                .lock()
                .expect("not poisoned")
                .started_with
                .push(startup);
            // What the real serve does: seed the claims before it is serving,
            // then announce them once it is.
            let seeded = if claims == dux_core::background_serve::ServeClaims::UndrivenPtys {
                self.ownership.claim_every_running_pty(engine)
            } else {
                Vec::new()
            };
            self.serving = true;
            self.publish_ownership_events(&seeded);
            Ok(self.urls())
        }

        fn set_tailscale_mode(&mut self, _engine: &Engine, mode: dux_core::config::TailscaleMode) {
            self.recorded.lock().unwrap().tailscale_modes.push(mode);
        }

        fn stop(&mut self, _engine: &mut Engine) {
            self.serving = false;
            self.control_core = true;
        }

        fn ownership(&self) -> Option<TuiOwnership> {
            self.serving.then(|| self.ownership.clone())
        }

        fn publish_ownership_events(&mut self, events: &[PtyOwnershipEvent]) {
            self.recorded
                .lock()
                .expect("not poisoned")
                .published
                .extend_from_slice(events);
        }
    }

    /// The reaction variants these tests care about, named. `EventReaction` has no
    /// public discriminant accessor, and a local matcher is clearer than one
    /// anyway: it says which variants the test is watching for.
    fn reaction_kind(reaction: &EventReaction) -> &'static str {
        match reaction {
            EventReaction::ApplyReloadedConfig(_) => "ApplyReloadedConfig",
            EventReaction::OpenNewAgentPromptForPr { .. } => "OpenNewAgentPromptForPr",
            EventReaction::Nothing => "Nothing",
            EventReaction::Status(_) => "Status",
            EventReaction::GithubFactsChanged => "GithubFactsChanged",
            EventReaction::SettingsChanged => "SettingsChanged",
            _ => "other",
        }
    }

    fn sample_project(id: &str, path: &str) -> crate::model::Project {
        crate::model::Project {
            id: id.to_string(),
            name: id.to_string(),
            path: path.to_string(),
            explicit_default_provider: None,
            default_provider: crate::model::ProviderKind::new("claude"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: crate::model::ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        }
    }

    fn resolved_pr() -> dux_core::worker::ResolvedPullRequest {
        dux_core::worker::ResolvedPullRequest {
            project: sample_project("p1", "/tmp/p1"),
            host: "github.com".to_string(),
            owner_repo: "octocat/Hello-World".to_string(),
            number: 42,
            title: "Fix bug".to_string(),
            state: "OPEN".to_string(),
            head_ref_name: "feature/pr-42".to_string(),
            custom_name: None,
            review_copy: ReviewCopyConsent::default(),
            ask_id: None,
            project_remote: None,
        }
    }

    fn pr_reaction(status_op_id: Option<String>) -> EventReaction {
        EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(resolved_pr()),
            status_op_id,
        }
    }

    /// A clone's op waiting for its worker, as a browser or this
    /// surface (`asked_by`) would have left it.
    fn a_clone_op(app: &mut App, asked_by: dux_core::engine::CloneAskedBy) -> String {
        let op = dux_core::engine::status_op("Cloning…".to_string()).resolve_in_handler(
            |outcome: &dux_core::clone_project::CloneOutcome| outcome.final_status(),
        );
        let id = op.id().to_string();
        app.engine.clones.pending.insert(
            id.clone(),
            dux_core::clone_project::PendingClone {
                op,
                from_web: asked_by == dux_core::engine::CloneAskedBy::Browser,
                repository_key: None,
                mode: dux_core::clone_project::CloneMode::Clone,
                destination: std::path::PathBuf::new(),
                review_copy: ReviewCopyConsent::default(),
            },
        );
        id
    }

    /// A clone of `path` ready to add, its worker's event for op `id`.
    fn a_finished_clone(
        id: String,
        path: std::path::PathBuf,
        agent: &str,
    ) -> dux_core::worker::WorkerEvent {
        dux_core::worker::WorkerEvent::RepositoryCloned {
            status_op_id: Some(id),
            path,
            agent_name: agent.to_string(),
            mode: dux_core::clone_project::CloneMode::Clone,
            repository_key: None,
            result: Ok(dux_core::clone_project::ClonedRepository {
                address: "/srv/remote.git".to_string(),
                branch: "main".to_string(),
                leading_branch: "main".to_string(),
                leading_branch_guess: None,
                name_taken: false,
                pull_request: None,
            }),
        }
    }

    fn a_web_pr_lookup_op(app: &mut App) -> String {
        let op = dux_core::engine::status_op("Resolving PR…".to_string()).resolve_in_handler(
            |_o: &dux_core::engine::WebPrLookupOutcome| dux_core::engine::Final::info("done"),
        );
        let id = op.id().to_string();
        app.engine.pending_web_pr_lookup_ops.insert(id.clone(), op);
        id
    }

    /// The routes read the two live `[server]` limits off cells the seam stores
    /// into, and the store must happen AFTER the terminal UI adopts the config:
    /// the reload is what fails, and a route answering the incoming caps while
    /// the old config is still in force is the whole hazard.
    #[test]
    fn an_applied_reload_hands_the_adopted_server_section_to_the_seam() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.engine.config.server.serve_while_tui = true;
        app.companion = Some(companion);
        let mut config = app.engine.config.clone();
        config.server.serve_while_tui = true;
        config.server.search_index_max_files = 17;
        config.server.access_log = !app.engine.config.server.access_log;

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));

        let applied = recorded
            .lock()
            .expect("not poisoned")
            .config_applied
            .clone();
        assert_eq!(applied.len(), 1, "one store per applied reload");
        assert_eq!(applied[0].search_index_max_files, 17);
        assert_eq!(
            applied[0].access_log, app.engine.config.server.access_log,
            "the seam is handed the section the engine actually adopted"
        );
    }

    /// A reload whose apply fails still adopts the new config, so the routes
    /// answer on the caps that are actually in force: the new ones.
    #[test]
    fn a_reload_whose_apply_fails_hands_the_seam_the_adopted_config() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.engine.config.server.serve_while_tui = true;
        app.companion = Some(companion);
        // Persisting the reloaded projects writes here, and a path under a
        // directory that does not exist fails the apply after validation passed.
        app.engine.paths.config_path = app
            .engine
            .paths
            .root
            .join("no-such-directory")
            .join("config.toml");
        let mut config = app.engine.config.clone();
        config.server.serve_while_tui = true;
        config.server.search_index_max_files = 17;

        app.apply_reaction(EventReaction::ApplyReloadedConfig(Box::new(config)));
        // The apply's answer is owed to both surfaces, so it rides the worker
        // lane and reaches this status line on the drain.
        app.drain_events();

        let (tone, message) = app.status.most_recent_tui().expect("a status");
        assert_eq!(
            tone,
            crate::app::StatusTone::Error,
            "the apply must be what failed, not something upstream: {message}"
        );
        let applied = recorded
            .lock()
            .expect("not poisoned")
            .config_applied
            .clone();
        assert_eq!(applied.len(), 1, "{applied:?}");
        assert_eq!(
            applied[0].search_index_max_files, 17,
            "the routes take the caps of the config in force"
        );
        assert_eq!(app.engine.config.server.search_index_max_files, 17);
    }

    /// A PR lookup a BROWSER started must not pop a name prompt in the terminal.
    ///
    /// The browser already sent the name and the web layer dispatches the create
    /// straight away, so a prompt here is a second create waiting on a keystroke
    /// nobody meant to give. This was one of the three concrete double-runs the
    /// origin routing exists for.
    #[test]
    fn a_web_originated_pr_lookup_opens_no_terminal_prompt() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        let id = a_web_pr_lookup_op(&mut app);

        app.apply_reaction(pr_reaction(Some(id)));

        assert!(
            matches!(app.prompt, PromptState::None),
            "a browser's PR create must not open the terminal's name prompt"
        );
    }

    /// The same reaction from the TERMINAL's own lookup still opens its prompt.
    /// The routing is about origin, not about the mode being on.
    #[test]
    fn a_tui_originated_pr_lookup_still_opens_its_prompt() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.apply_reaction(pr_reaction(Some("a-tui-op-id".to_string())));

        assert!(
            matches!(app.prompt, PromptState::NameNewAgent { .. }),
            "the terminal's own PR lookup must still prompt for a name, got {:?}",
            std::mem::discriminant(&app.prompt)
        );
    }

    /// With NOTHING serving, the routing must not fire at all, even though the
    /// engine's web pending-op maps can still hold entries (a flip that came back
    /// leaves them behind). Skipping then would leave the reaction unhandled by
    /// anyone.
    #[test]
    fn with_no_companion_serving_every_reaction_is_the_terminals() {
        let mut app = test_app(default_bindings());
        let id = a_web_pr_lookup_op(&mut app);

        app.apply_reaction(pr_reaction(Some(id)));

        assert!(
            matches!(app.prompt, PromptState::NameNewAgent { .. }),
            "with no web layer running, the terminal owns every reaction"
        );
    }

    /// The seam is wired into the DRAIN, not just callable. Proven with a real
    /// worker event on the real channel, because "the helper works" and "the
    /// helper is called" are different claims and only the second one matters.
    #[test]
    fn draining_a_worker_event_lends_it_to_the_seam_before_applying_it() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.engine
            .worker_tx
            .send(dux_core::worker::WorkerEvent::ResourceStatsReady(
                Vec::new(),
                false,
            ))
            .expect("the engine's worker channel is open");

        app.drain_events();

        let reactions = recorded.lock().expect("not poisoned").reactions.clone();
        assert!(
            !reactions.is_empty(),
            "the drain must hand every reaction to the seam; it handed over nothing"
        );
    }

    /// A status the engine produced from a worker reaches BOTH surfaces while
    /// both are up (a gh error on the terminal's status line must also reach a
    /// browser), so the drained path is walked end to end rather than the seam
    /// being poked directly.
    #[test]
    fn a_worker_born_status_reaches_the_terminal_and_the_seam() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.engine.projects.push(sample_project("p1", "/tmp/p1"));
        app.engine.sessions.push(dux_core::model::AgentSession {
            id: "s1".to_string(),
            slot_tab_id: "s1-slot".to_string(),
            provider: dux_core::model::ProviderKind::from_str("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: dux_core::model::SessionStatus::Detached,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "p1".to_string(),
                    project_path: Some("/tmp/p1".to_string()),
                    source_branch: "main".to_string(),
                    branch_name: "feat/x".to_string(),
                    initial_branch: "feat/x".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: "/tmp/p1/wt".to_string(),
                },
            ),
        });
        app.engine
            .worker_tx
            .send(dux_core::worker::WorkerEvent::PullRequestResolved {
                result: Err("Failed to resolve PR #48 from o/r: no such pull request.".into()),
                purpose: dux_core::worker::PrLookupPurpose::Attach {
                    session_id: "s1".to_string(),
                },
                status_op_id: None,
            })
            .expect("the engine's worker channel is open");

        app.drain_events();

        assert!(
            app.status
                .most_recent_tui()
                .is_some_and(|(_, message)| message.contains("#48")),
            "the terminal shows it, as it always did"
        );
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"Status".to_string()),
            "and the seam is handed the same reaction, or the browser never learns"
        );
    }

    /// A config reload has to reach the web layer, because the terminal's own
    /// reload arm has never had a reason to announce one and browsers need to
    /// refetch. The seam is what carries it, and it must be handed the reaction
    /// BEFORE `apply_reaction` consumes it.
    #[test]
    fn the_seam_sees_a_config_reload_before_the_terminal_applies_it() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        let reaction = EventReaction::ApplyReloadedConfig(Box::new(app.engine.config.clone()));
        app.notify_companion(&reaction);
        app.apply_reaction(reaction);

        assert_eq!(
            recorded.lock().expect("not poisoned").reactions,
            vec!["ApplyReloadedConfig".to_string()],
            "the reload must reach the seam, or a browser never learns config changed"
        );
    }

    /// Turning the GitHub integration off here starts no probe, so nothing
    /// else would tell a browser on this serve that the switch, whether GitHub
    /// features work and the clone dialog's GitHub hosts all moved.
    #[test]
    fn switching_the_github_integration_here_tells_the_browsers() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.engine.github_integration_enabled = true;
        app.engine.config.ui.github_integration = true;

        app.toggle_github_integration();

        assert!(!app.engine.github_integration_enabled);
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"GithubFactsChanged".to_string()),
            "the browsers must be told to refetch their bootstrap document"
        );
    }

    /// The setting that hides finished pull requests rides the browsers'
    /// bootstrap document, so toggling it here has them refetch it.
    #[test]
    fn toggling_hide_finished_pull_requests_here_tells_the_browsers() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.execute_command("toggle-hide-finished-prs")
            .expect("toggle");

        assert!(app.engine.config.ui.hide_finished_pull_requests);
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "the browsers must be told to refetch their bootstrap document"
        );
    }

    /// The global default provider rides the browsers' bootstrap document, so
    /// changing it here has them refetch it.
    #[test]
    fn changing_the_default_provider_here_tells_the_browsers() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.open_change_default_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| !option.is_current)
                    .expect("another provider");
            }
            other => panic!("expected the default provider picker, got {other:?}"),
        }

        app.apply_change_default_provider();

        assert!(
            app.status
                .text()
                .contains("Global default provider changed"),
            "{}",
            app.status.text()
        );
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "the browsers must be told to refetch their bootstrap document"
        );
    }

    /// Every preference toggle and sort change that rides the browsers'
    /// bootstrap document tells connected browsers at once.
    #[test]
    fn every_browser_visible_config_toggle_and_sort_here_tells_the_browsers() {
        for command in [
            "toggle-remove-git-pane",
            "toggle-always-show-tabs",
            "toggle-nerd-font-icons",
            "toggle-tab-to-agent",
            "toggle-randomized-pet-name-default",
            "toggle-pr-banner-position",
            "sort-agents",
        ] {
            let mut app = test_app(default_bindings());
            let (companion, recorded) = FakeCompanion::serving();
            app.companion = Some(companion);

            app.execute_command(command)
                .unwrap_or_else(|err| panic!("{command}: {err:#}"));

            let reactions = recorded.lock().expect("not poisoned").reactions.clone();
            assert!(
                reactions.contains(&"SettingsChanged".to_string()),
                "{command}: expected SettingsChanged for browsers, got {reactions:?}"
            );
        }
    }

    /// Tailscale mode, macro edits/deletions and global environment saves all
    /// ride the browsers' bootstrap document, so changing any of them here
    /// tells connected browsers; a rolled-back global env save does not.
    #[test]
    fn changing_tailscale_macros_and_global_env_here_tells_the_browsers() {
        // Tailscale mode.
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.save_and_apply_tailscale_mode(dux_core::config::TailscaleMode::No);
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "tailscale mode change must tell the browsers"
        );

        // Macro save and delete.
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.open_edit_macros();
        if let PromptState::EditMacros { editing, .. } = &mut app.prompt {
            *editing = Some(crate::app::MacroEditState {
                id: None,
                name_input: crate::app::text_input::TextInput::with_text("greet".to_string()),
                text_input: crate::app::text_input::TextInput::with_text("hello".to_string()),
                surface: crate::config::MacroSurface::Both,
                focus: crate::app::MacroEditFocus::Save,
            });
        }
        app.save_macro_edit();
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "saving a macro must tell the browsers"
        );

        recorded.lock().expect("not poisoned").reactions.clear();
        if let PromptState::EditMacros { pending_delete, .. } = &mut app.prompt {
            *pending_delete = Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: crate::app::ConfirmFocus::Confirm,
            });
        }
        app.resolve_confirm_delete_macro(crate::app::ConfirmAnswer::Confirm);
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "deleting a macro must tell the browsers"
        );

        // Global env save.
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.open_configure_global_env();
        if let PromptState::ConfigureGlobalEnv { input, .. } = &mut app.prompt {
            input.set_text("FOO=bar".to_string());
        }
        app.apply_configure_global_env().expect("save global env");
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "saving global env must tell the browsers"
        );

        // A failed global env save rolls back memory, so nothing changed for browsers.
        recorded.lock().expect("not poisoned").reactions.clear();
        app.engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer(
            &app.engine.paths.config_path,
        );
        app.open_configure_global_env();
        if let PromptState::ConfigureGlobalEnv { input, .. } = &mut app.prompt {
            input.set_text("BAZ=qux".to_string());
        }
        app.apply_configure_global_env().expect("failed global env");
        assert!(
            !recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "a rolled-back global env save must not tell browsers settings changed"
        );
    }

    /// Reordering the agent list switches `ui.agent_sort` to manual, so the
    /// first reorder from a computed sort tells browsers to refetch bootstrap;
    /// a second reorder once already manual does not emit a redundant notice.
    #[test]
    fn reordering_the_list_onto_manual_sort_here_tells_the_browsers() {
        let mut app = test_app(default_bindings());
        let first_id = app.engine.sessions[0].id.clone();
        let mut second = app.engine.sessions[0].clone();
        second.id = "s2".to_string();
        second.slot_tab_id = "s2".to_string();
        second
            .workspace
            .as_managed_mut()
            .expect("managed")
            .branch_name = "feat/two".to_string();
        app.engine.session_store.create_session(&second).unwrap();
        app.engine.sessions.push(second);
        app.engine.config.ui.agent_sort = "name".to_string();
        app.rebuild_left_items();

        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        let baseline = vec![
            crate::app::LeftRow::Agent(first_id.clone()),
            crate::app::LeftRow::Agent("s2".to_string()),
        ];
        let swapped = vec![
            crate::app::LeftRow::Agent("s2".to_string()),
            crate::app::LeftRow::Agent(first_id),
        ];

        app.apply_list_order(&baseline, &swapped, &swapped[0]);
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert!(
            recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "flipping sort to manual must tell browsers to refetch bootstrap"
        );

        recorded.lock().expect("not poisoned").reactions.clear();
        app.apply_list_order(&swapped, &baseline, &baseline[0]);
        assert!(
            !recorded
                .lock()
                .expect("not poisoned")
                .reactions
                .contains(&"SettingsChanged".to_string()),
            "reordering while already on manual sort changes no config setting"
        );
    }

    /// An open clone form's untouched destination follows the GitHub hosts as
    /// they move, and an edited one stays the user's.
    #[test]
    fn an_open_clone_form_follows_the_github_hosts_until_its_destination_is_edited() {
        let mut app = test_app(default_bindings());
        app.open_clone_project_prompt();
        let page = "https://ghe.corp.example/owner/repo/issues";
        let destination = |app: &App| match &app.prompt {
            PromptState::CloneProject { destination, .. } => destination.text.clone(),
            _ => panic!("the clone form is open"),
        };
        if let PromptState::CloneProject { address, .. } = &mut app.prompt {
            address.set_text(page.to_string());
        }
        app.refresh_clone_destination_suggestion();
        assert!(
            destination(&app).ends_with("/issues"),
            "{}",
            destination(&app)
        );

        app.engine.github_integration_enabled = true;
        app.engine
            .set_github_host_policy(dux_core::gh::GithubHostPolicy::Hosts(
                ["ghe.corp.example".to_string()].into(),
            ));
        app.apply_reaction(EventReaction::GithubFactsChanged);
        assert!(
            destination(&app).ends_with("/repo"),
            "{}",
            destination(&app)
        );

        if let PromptState::CloneProject {
            destination,
            destination_edited,
            ..
        } = &mut app.prompt
        {
            destination.set_text("/srv/mine".to_string());
            *destination_edited = true;
        }
        app.engine.github_integration_enabled = false;
        app.apply_reaction(EventReaction::GithubFactsChanged);
        assert_eq!(destination(&app), "/srv/mine");
    }

    /// A change made in a browser has to rebuild this surface's sidebar. Nothing
    /// on this surface has any other reason to: the change did not arrive through
    /// its own event stream. The rebuilt list keeps the cursor on the agent it
    /// was on, found by id, so a delete, a reorder or a terminal row leaving
    /// above it does not slide this surface onto another agent and draw that one. When
    /// its own agent is the one deleted, the cursor rests on no row rather than
    /// on a neighbour it was never on.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one app, each step asserting on the state the previous step left"
    )]
    fn a_change_made_elsewhere_rebuilds_the_sidebar_and_the_cursor_keeps_its_agent() {
        type Case = (
            &'static str,
            Lend,
            EngineChange,
            Option<&'static str>,
            &'static [&'static str],
        );
        enum Lend {
            Service,
            Fanout,
            /// A terminal's process ends, which the drain prunes before the
            /// companion is serviced.
            Drain,
        }
        let delete = |id: &'static str| -> EngineChange {
            Box::new(move |engine: &mut Engine| engine.sessions.retain(|s| s.id != id))
        };
        let cases: Vec<Case> = vec![
            (
                "a delete above",
                Lend::Service,
                delete("agent-a"),
                Some("agent-c"),
                &["agent-c-slot"],
            ),
            (
                "a reorder",
                Lend::Service,
                Box::new(|engine: &mut Engine| engine.sessions.rotate_right(1)),
                Some("agent-c"),
                &["agent-c-slot"],
            ),
            (
                "a sort change",
                Lend::Service,
                Box::new(|engine: &mut Engine| {
                    engine.config.ui.agent_sort = "name_desc".to_string();
                }),
                Some("agent-c"),
                &["agent-c-slot"],
            ),
            (
                "a delete the fanout finishes",
                Lend::Fanout,
                delete("agent-a"),
                Some("agent-c"),
                &["agent-c-slot"],
            ),
            (
                "a terminal closed above",
                Lend::Service,
                Box::new(|engine: &mut Engine| {
                    let first = engine
                        .companion_terminals
                        .iter()
                        .min_by_key(|(_, terminal)| terminal.sort_order)
                        .map(|(id, _)| id.clone())
                        .expect("a terminal");
                    engine.companion_terminals.remove(&first);
                }),
                Some("agent-c"),
                &["agent-c-slot"],
            ),
            (
                "a terminal above exited from a browser",
                Lend::Drain,
                Box::new(|engine: &mut Engine| {
                    let first = engine
                        .companion_terminals
                        .values()
                        .min_by_key(|terminal| terminal.sort_order)
                        .expect("a terminal");
                    first.client.write_bytes(b"\x04").expect("end its input");
                }),
                Some("agent-c"),
                &["agent-c-slot"],
            ),
            (
                "its own agent stopped into the collapsed tail",
                Lend::Service,
                Box::new(|engine: &mut Engine| {
                    engine
                        .providers
                        .remove(TabIdRef::new("agent-c-slot"))
                        .expect("agent-c was running");
                    engine.mark_session_status("agent-c", crate::model::SessionStatus::Detached);
                }),
                None,
                &[],
            ),
            (
                "its own agent deleted",
                Lend::Service,
                delete("agent-c"),
                None,
                &[],
            ),
        ];
        for (name, lend, change, selected, drawn) in cases {
            let mut app = test_app(default_bindings());
            let (companion, recorded) = FakeCompanion::serving();
            app.companion = Some(companion);
            app.engine.config.ui.agent_sort = "manual".to_string();
            app.engine.config.terminal.command = "cat".to_string();
            app.engine.config.terminal.args = vec![];
            let base = app.engine.sessions[0].clone();
            app.engine.sessions.clear();
            for id in ["agent-a", "agent-c", "agent-b"] {
                let mut session = base.clone();
                session.id = id.to_string();
                session.slot_tab_id = format!("{id}-slot");
                session.title = Some(id.to_string());
                session.status = crate::model::SessionStatus::Active;
                app.engine.sessions.push(session);
            }
            for _ in 0..3 {
                app.engine
                    .create_standalone_terminal(24, 80)
                    .expect("standalone terminal");
            }
            let client = crate::pty::PtyClient::spawn(
                "/bin/sh",
                &["-c".to_string(), "sleep 30".to_string()],
                std::path::Path::new("."),
                24,
                80,
                1_000,
            )
            .expect("spawn pty");
            app.engine
                .providers
                .insert(TabId::new("agent-c-slot".to_string()), client);
            app.rebuild_left_items();
            app.reselect_left_session("agent-c");
            let first_terminal = app
                .engine
                .companion_terminals
                .iter()
                .min_by_key(|(_, terminal)| terminal.sort_order)
                .map(|(id, _)| id.clone())
                .expect("a terminal");
            let before = app.left_items_cache.len();
            recorded.lock().expect("not poisoned").mutated_next = true;
            match lend {
                Lend::Service => {
                    recorded.lock().expect("not poisoned").change_in_service = Some(change);
                }
                Lend::Fanout => {
                    recorded.lock().expect("not poisoned").change_in_fanout = Some(change);
                }
                Lend::Drain => {
                    change(&mut app.engine);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
                    while !app
                        .engine
                        .companion_terminals
                        .get_mut(&first_terminal)
                        .is_some_and(|t| t.client.is_exited() && t.client.try_wait().is_some())
                    {
                        assert!(std::time::Instant::now() < deadline, "{name}: never exited");
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    app.drain_events();
                }
            }

            if matches!(lend, Lend::Fanout) {
                let routing = app.companion_routing();
                app.notify_companion(&EventReaction::RebuildLeftItems);
                app.apply_routed_reaction(EventReaction::RebuildLeftItems, &routing);
            }
            app.service_companion();
            let mut screen = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30))
                .expect("terminal");
            screen.draw(|frame| app.render(frame)).expect("render");

            assert!(
                app.left_items_cache.len() <= before,
                "{name}: the sidebar rebuilt"
            );
            assert_eq!(
                app.selected_session().map(|s| s.id.as_str()),
                selected,
                "{name}: the cursor's agent"
            );
            let attached: Vec<String> = app
                .engine
                .attachments
                .connections(std::time::Instant::now())
                .into_iter()
                .filter(|connection| {
                    connection.surface == dux_core::attachments::Surface::TerminalUi
                })
                .flat_map(|connection| connection.attachments)
                .map(|attachment| attachment.target.id)
                .collect();
            assert_eq!(attached, drawn, "{name}: what this surface draws");
            assert_eq!(
                recorded.lock().expect("not poisoned").serviced,
                1,
                "{name}: the seam is serviced once per iteration"
            );
        }
    }

    /// Under one engine, a browser's Preferences save writes `engine.config`
    /// directly. Anything this surface caches off that config would stay stale
    /// until a manual reload, so the seam re-seeds the fields the web can write.
    #[test]
    fn a_web_written_preference_re_seeds_this_surfaces_cached_view_state() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.engine.config.ui.show_changes_pane = true;
        app.panes.right_hidden = false;
        app.focus = FocusPane::Files;
        {
            let mut recorded = recorded.lock().expect("not poisoned");
            recorded.mutated_next = true;
            recorded.hide_changes_pane = true;
        }

        app.service_companion();

        assert!(
            app.panes.right_hidden,
            "the changes pane follows the preference the browser saved"
        );
        assert_ne!(
            app.focus,
            FocusPane::Files,
            "focus must leave a pane that is no longer on screen"
        );
    }

    /// The seam is told what this surface applied, so a keystroke here opens the
    /// web layer's change gate on the same iteration instead of waiting for its
    /// slow fingerprint backstop.
    #[test]
    fn servicing_reports_this_surfaces_apply_count() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.service_companion();
        let _ = app.engine.apply(dux_core::engine::Command::RecoverConfig);
        app.service_companion();

        let activity = recorded.lock().expect("not poisoned").activity.clone();
        assert_eq!(activity.len(), 2, "reported once per iteration");
        assert!(
            activity[1] > activity[0],
            "an apply between iterations must be visible to the seam: {activity:?}"
        );
    }

    /// No core at all means nothing is lent the engine, and no cost is paid. A
    /// core that serves only the control socket is lent it like a serving one,
    /// because a command-line client's request waits on it.
    #[test]
    fn a_companion_with_no_core_is_never_lent_the_engine_and_a_socket_core_is() {
        let mut app = test_app(default_bindings());
        let companion = |control_core: bool, recorded: &Arc<Mutex<Recorded>>| {
            Box::new(FakeCompanion {
                serving: false,
                control_core,
                recorded: Arc::clone(recorded),
                ownership: TuiOwnership::seat(Arc::new(
                    dux_core::pty_owners::PtySizeOwners::default(),
                )),
            })
        };
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        app.companion = Some(companion(false, &recorded));

        app.notify_companion(&EventReaction::Nothing);
        app.service_companion();

        {
            let recorded = recorded.lock().expect("not poisoned");
            assert_eq!(recorded.reactions, Vec::<String>::new());
            assert_eq!(recorded.serviced, 0);
            assert_eq!(recorded.activity, Vec::<u64>::new());
        }

        let socket_core = Arc::new(Mutex::new(Recorded::default()));
        app.companion = Some(companion(true, &socket_core));

        app.notify_companion(&EventReaction::Nothing);
        app.service_companion();

        let recorded = socket_core.lock().expect("not poisoned");
        assert_eq!(recorded.reactions, vec!["Nothing".to_string()]);
        assert_eq!(recorded.serviced, 1);
        assert_eq!(recorded.activity.len(), 1);
    }

    /// The poll interval IS a browser's request latency while serving, so it is
    /// capped. Off, the lazy cadence stands and idle CPU is unchanged.
    #[test]
    fn the_poll_interval_is_capped_only_while_serving() {
        let mut app = test_app(default_bindings());
        assert_eq!(
            app.max_poll_ms(),
            u64::MAX,
            "not serving, nothing constrains the poll"
        );

        // The plain terminal UI's core serves the control socket and nothing a
        // browser opens: no crumb, no count, no seat, and the lazy poll stands.
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        recorded.lock().expect("not poisoned").browsers = 3;
        assert!(app.companion.as_ref().is_some_and(|c| c.has_core()));
        assert_eq!(app.max_poll_ms(), u64::MAX);
        assert_eq!(app.serving_chip(), None);
        assert_eq!(app.companion.as_ref().map(|c| c.browsers()), Some(0));
        assert!(
            app.companion
                .as_ref()
                .is_some_and(|c| c.ownership().is_none())
        );

        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        assert_eq!(app.max_poll_ms(), SERVING_POLL_CAP_MS);
        const {
            // At least as tight as the animation cadence the TUI already polls
            // at, and under the dedicated actor loop's own 50ms tick.
            assert!(SERVING_POLL_CAP_MS <= 33);
        }
        // The two branches that actually wait: the structured-event poll's idle
        // interval and the raw-stdin poll's fixed one. Both take the minimum.
        assert_eq!(100u64.min(app.max_poll_ms()), SERVING_POLL_CAP_MS);
        assert_eq!(33u64.min(app.max_poll_ms()), SERVING_POLL_CAP_MS);
    }

    /// Asking to start a server that is already serving is a transient refusal:
    /// the user reads it, and the line clears itself rather than holding the
    /// message until whatever they do next writes over it.
    #[test]
    fn the_already_serving_refusal_leaves_the_status_line_on_its_own() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        let window = std::time::Duration::from_secs(6);
        app.status.set_clear_after(window);

        app.start_background_server(BackgroundServerStart::UserRequest);
        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("already serving in the background"),
            "the refusal must be on the line first: {message}"
        );

        let now = std::time::Instant::now();
        let _ = app
            .status
            .tick(now + window * 2, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            app.status.most_recent_tui().is_some(),
            "a warning outlasts the plain info window"
        );

        let _ = app
            .status
            .tick(now + window * 3, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            app.status.most_recent_tui().is_none(),
            "three windows on, the refusal must be gone: {:?}",
            app.status.most_recent_tui()
        );
    }

    /// The flip and the background server bind the same addresses, so flipping
    /// while serving would fail on dux's own port. Refuse with the reason and both
    /// ways out instead.
    #[test]
    fn flipping_while_serving_in_the_background_is_refused_with_a_reason() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.start_web_server();

        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("already serving in the background"),
            "the refusal must say why: {message}"
        );
        assert!(
            message.contains("stop-background-server"),
            "and how to get the flip instead: {message}"
        );
        assert!(
            !app.serving.flip_preflight_pending,
            "no pre-flight may be dispatched"
        );
    }

    /// The flip refusal covers a background start that is still in its bind
    /// pre-flight, too: that worker holds the ports, so the flip would collide
    /// with dux itself and say something less useful about it.
    #[test]
    fn flipping_while_a_background_start_is_in_flight_is_refused_too() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        app.serving.background_preflight_pending = true;

        app.start_web_server();

        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("already starting the web server in the background"),
            "the refusal must name the start that is in flight: {message}"
        );
        assert!(
            !app.serving.flip_preflight_pending,
            "no competing pre-flight may be dispatched"
        );
    }

    /// Asking to start while already serving says where it is rather than
    /// spawning a second pre-flight that would collide with the live listener.
    #[test]
    fn starting_while_already_serving_says_where_it_is() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.start_background_server(BackgroundServerStart::UserRequest);

        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("127.0.0.1:8080"),
            "the message must name the address: {message}"
        );
        assert!(
            !app.serving.background_preflight_pending,
            "no second pre-flight may be dispatched"
        );
    }

    /// Bring a start all the way to its success outcome without binding anything
    /// real: the fake companion ignores the listeners it is handed and reports its
    /// own address back.
    pub(crate) fn finish_a_start(app: &mut App, warning: Option<String>) {
        finish_a_start_with(app, warning, dux_core::serve_log::StartupNotes::default());
    }

    fn finish_a_start_with(
        app: &mut App,
        warning: Option<String>,
        startup: dux_core::serve_log::StartupNotes,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
        app.apply_background_server_preflight(
            Ok((vec![listener], vec!["http://127.0.0.1:8080".to_string()])),
            warning,
            startup,
        );
    }

    /// A client asked for a reload, and the reload's barrier has closed.
    fn ask_for_a_reload(app: &mut App, id: &str) {
        app.engine
            .open_operation(id, dux_core::operations::OperationKind::ConfigReload);
        app.engine
            .operations
            .await_reload(id, dux_core::engine::ReloadSlot::Now);
        app.engine.operations.reload_closed();
    }

    fn record_state(app: &App, id: &str) -> dux_core::operations::OperationState {
        app.engine
            .operations
            .peek(id, std::time::Instant::now())
            .expect("the record is kept")
            .state
    }

    fn record_message(app: &App, id: &str) -> String {
        app.engine
            .operations
            .peek(id, std::time::Instant::now())
            .expect("the record is kept")
            .message
    }

    fn status_now(app: &App) -> (StatusTone, String) {
        app.status
            .most_recent_tui()
            .expect("the keyed busy must have resolved to a final")
    }

    /// The boot path decides the trigger itself, so a test drives the same
    /// condition the run loop does rather than handing the enum in by hand.
    #[test]
    fn the_config_autostart_path_reports_as_a_start_the_config_made() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        app.engine.config.server.serve_while_tui = true;

        app.start_background_server_from_config();
        let startup = dux_core::serve_log::StartupNotes {
            warnings: vec!["Tailscale not detected (test).".to_string()],
            bind_warnings: vec!["could not bind the Tailscale address".to_string()],
            tailscale_detected: true,
        };
        finish_a_start_with(&mut app, None, startup.clone());
        assert_eq!(
            recorded.lock().expect("not poisoned").started_with,
            vec![startup],
            "the serve is told what the pre-flight learned, for its log"
        );

        let (tone, message) = status_now(&app);
        assert_eq!(tone, StatusTone::Warning, "{message}");
        assert!(
            message.starts_with("The background web server was already on"),
            "{message}"
        );
    }

    /// With the setting off, the boot path starts nothing and says nothing.
    #[test]
    fn the_config_autostart_path_is_inert_when_the_setting_is_off() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        app.engine.config.server.serve_while_tui = false;

        app.start_background_server_from_config();

        assert!(!app.serving.background_preflight_pending);
        assert!(app.status.most_recent_tui().is_none());
    }

    /// The listener the config brought up at boot is the one start nobody on this
    /// keyboard performed, so its outcome leads with the fact and the address and
    /// takes the warning tone. On a single most-recent-wins line an info clears
    /// after one window, which at startup means the user is never told that a
    /// listener was already up before they sat down.
    #[test]
    fn the_startup_autostart_warns_that_the_server_was_already_on() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();

        app.start_background_server(BackgroundServerStart::ConfigAtStartup);
        finish_a_start(&mut app, None);

        let (tone, message) = status_now(&app);
        assert_eq!(
            tone,
            StatusTone::Warning,
            "an info at boot clears after one window and nobody sees it: {message}"
        );
        assert_eq!(
            message,
            "The background web server was already on and is listening on \
             http://127.0.0.1:8080. No password is set, so anyone who can reach it drives your agents; set one \
             with \"dux config set server.auth.password\", or keep it on a network you trust. \
             Use stop-background-server to stop it.",
        );

        // And it really does outlast the plain info window, which is the whole
        // reason for the tone.
        let window = std::time::Duration::from_secs(6);
        app.status.set_clear_after(window);
        let now = std::time::Instant::now();
        let _ = app
            .status
            .tick(now + window * 2, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            app.status.most_recent_tui().is_some(),
            "a warning outlasts the plain info window"
        );
    }

    /// The bind's own warning replaces the trust sentence rather than joining it:
    /// the line is already the longest one this surface writes.
    #[test]
    fn the_startup_autostart_folds_in_a_bind_warning() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();

        app.start_background_server(BackgroundServerStart::ConfigAtStartup);
        finish_a_start(
            &mut app,
            Some("Tailscale was not detected, so this is loopback only.".to_string()),
        );

        let (tone, message) = status_now(&app);
        assert_eq!(tone, StatusTone::Warning);
        assert_eq!(
            message,
            "The background web server was already on and is listening on \
             http://127.0.0.1:8080. Tailscale was not detected, so this is loopback only. Use \
             stop-background-server to stop it.",
        );
    }

    /// PINNED. The palette command is a start the user just performed and reads
    /// exactly as it always has, in both tones. Only the startup autostart changed.
    #[test]
    fn the_manual_start_reports_exactly_what_it_always_did() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();

        app.start_background_server(BackgroundServerStart::UserRequest);
        finish_a_start(&mut app, None);

        let (tone, message) = status_now(&app);
        assert_eq!(tone, StatusTone::Info);
        assert_eq!(
            message,
            "The web UI is serving in the background on http://127.0.0.1:8080, and your agents \
             keep running here. No password is set, so anyone who can reach it drives your agents; set one \
             with \"dux config set server.auth.password\", or keep it on a network you trust. \
             Use \
             stop-background-server to stop serving.",
        );

        app.stop_background_server_quietly();
        app.start_background_server(BackgroundServerStart::UserRequest);
        finish_a_start(
            &mut app,
            Some("Tailscale was not detected, so this is loopback only.".to_string()),
        );

        let (tone, message) = status_now(&app);
        assert_eq!(tone, StatusTone::Warning);
        assert_eq!(
            message,
            "The web UI is serving in the background on http://127.0.0.1:8080, and your agents \
             keep running here. Tailscale was not detected, so this is loopback only. Use \
             stop-background-server to stop serving.",
        );
    }

    /// A reload that turned the setting on is a live act the user just took and
    /// they are looking at the screen when it lands, so it reports like the
    /// palette command rather than like the startup autostart.
    #[test]
    fn a_reload_that_turns_it_on_reports_like_the_manual_start() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();

        ask_for_a_reload(&mut app, "bind-ok");
        app.apply_serve_while_tui_setting(ServeWanted::On);
        assert!(app.serving.background_preflight_pending);
        app.engine.finish_config_reload_operations(
            &dux_core::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() },
        );
        assert_eq!(
            record_state(&app, "bind-ok"),
            dux_core::operations::OperationState::Running,
            "the reload is not over while the listener it started is binding"
        );
        finish_a_start(&mut app, None);
        assert_eq!(
            record_state(&app, "bind-ok"),
            dux_core::operations::OperationState::Succeeded
        );

        let (tone, message) = status_now(&app);
        assert_eq!(
            tone,
            StatusTone::Info,
            "not the startup autostart: {message}"
        );
        assert_eq!(
            message,
            "The web UI is serving in the background on http://127.0.0.1:8080, and your agents \
             keep running here. No password is set, so anyone who can reach it drives your agents; set one \
             with \"dux config set server.auth.password\", or keep it on a network you trust. \
             Use \
             stop-background-server to stop serving.",
        );
    }

    /// Stopping turns the listener off, saves the choice, and says the agents are
    /// untouched, because "stopped the server" reads like "stopped my work".
    #[test]
    fn stopping_saves_the_choice_and_says_the_agents_are_untouched() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.engine.config.server.serve_while_tui = true;

        app.stop_background_server();

        assert!(!app.background_server_is_serving());
        assert!(
            !app.engine.config.server.serve_while_tui,
            "the choice is saved, or a restart brings the listener back"
        );
        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("agents"),
            "the message must say the agents are unaffected: {message}"
        );
    }

    /// Leaving the terminal UI stops the serve, and it goes through the same
    /// quiet stop the palette command and the config transition use.
    ///
    /// This matters for a reason that is not visible at the call site: stopping
    /// trips the PTY forwarders' teardown flag BEFORE anything waits on the
    /// serve's runtime, and the forwarders are parked on channels the engine still
    /// owns. An implicit drop instead of this call would block on tasks that never
    /// notice. The `App::run` teardown that calls this is not itself covered by a
    /// test, because driving the run loop needs a real terminal; the two halves
    /// either side of it are.
    #[test]
    fn a_quiet_stop_turns_the_listener_off_without_touching_config_or_status() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.engine.config.server.serve_while_tui = true;

        app.stop_background_server_quietly();

        assert!(!app.background_server_is_serving(), "the listener is off");
        assert!(
            app.engine.config.server.serve_while_tui,
            "quitting is not a decision to stop serving next time"
        );
        assert!(
            app.status.most_recent_tui().is_none(),
            "nothing to announce on a surface that is going away"
        );
    }

    /// A reload that flipped the setting acts on it, in both directions. Waiting
    /// for the next start would mean a user who edited the file to turn the
    /// listener off still has one.
    #[test]
    fn a_reloaded_setting_turns_the_listener_off_and_on() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.apply_serve_while_tui_setting(ServeWanted::Off);
        assert!(
            !app.background_server_is_serving(),
            "a reload that turned it off must stop the listener"
        );

        // And back on: the fake's `start` needs no listeners, so this exercises
        // the transition rather than a real bind.
        app.apply_serve_while_tui_setting(ServeWanted::On);
        assert!(
            app.serving.background_preflight_pending,
            "a reload that turned it on must dispatch the bind pre-flight"
        );

        // A start the reload set off that then fails to bind, and one the
        // terminal UI refuses outright, each make the reload partial and say
        // why.
        finish_a_start(&mut app, None);
        app.stop_background_server_quietly();
        let applied =
            dux_core::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() };
        ask_for_a_reload(&mut app, "bind-fails");
        app.apply_serve_while_tui_setting(ServeWanted::On);
        app.engine.finish_config_reload_operations(&applied);
        app.apply_background_server_preflight(
            Err("Port 8080 is in use.".to_string()),
            None,
            dux_core::serve_log::StartupNotes::default(),
        );
        assert_eq!(
            record_state(&app, "bind-fails"),
            dux_core::operations::OperationState::Partial
        );
        assert!(
            record_message(&app, "bind-fails").contains("Port 8080 is in use."),
            "{}",
            record_message(&app, "bind-fails")
        );

        ask_for_a_reload(&mut app, "start-refused");
        app.serving.flip_preflight_pending = true;
        app.apply_serve_while_tui_setting(ServeWanted::On);
        app.engine.finish_config_reload_operations(&applied);
        assert_eq!(
            record_state(&app, "start-refused"),
            dux_core::operations::OperationState::Partial
        );
        assert!(
            record_message(&app, "start-refused").contains("handing this terminal over"),
            "{}",
            record_message(&app, "start-refused")
        );

        // A reload that turns off a start still binding is over once that
        // start has been cancelled.
        app.serving.flip_preflight_pending = false;
        app.apply_serve_while_tui_setting(ServeWanted::On);
        ask_for_a_reload(&mut app, "cancels");
        app.apply_serve_while_tui_setting(ServeWanted::Off);
        app.engine.finish_config_reload_operations(&applied);
        assert_eq!(
            record_state(&app, "cancels"),
            dux_core::operations::OperationState::Running
        );
        finish_a_start(&mut app, None);
        assert_eq!(
            record_state(&app, "cancels"),
            dux_core::operations::OperationState::Succeeded
        );
    }

    /// THE REAL SHAPE OF THE DOUBLE-RUN. A browser's PR create must not pop a name
    /// prompt here even though the web fanout, which runs FIRST, has already taken
    /// its pending op out of the map the routing reads.
    ///
    /// The fake companion removes the entry exactly as `drive_pr_lookup_followup`
    /// does, and the whole thing goes through the real `drain_events` on a real
    /// worker event, so "the verdict is taken before the fanout" is what is being
    /// asserted rather than "the helper works".
    ///
    /// A browser's clone is the same shape: its follow-up adds a project and
    /// dispatches an agent, so it runs once, in the web layer, while a clone this
    /// surface started is this surface's to finish, serving or not.
    #[test]
    fn a_web_create_runs_once_even_after_the_fanout_consumed_its_op() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        recorded.lock().expect("not poisoned").fanout_consumes_ops = true;
        let id = a_web_pr_lookup_op(&mut app);
        app.engine
            .worker_tx
            .send(dux_core::worker::WorkerEvent::PullRequestResolved {
                result: Ok(resolved_pr()),
                purpose: dux_core::worker::PrLookupPurpose::CreateAgent,
                status_op_id: Some(id.clone()),
            })
            .expect("the engine's worker channel is open");

        app.drain_events();

        assert!(
            app.engine.pending_web_pr_lookup_ops.is_empty(),
            "the fake stands in for the fanout, which resolves and removes the op"
        );
        assert!(
            matches!(app.prompt, PromptState::None),
            "a browser's PR create must not open the terminal's name prompt; the verdict has \
             to be taken before the fanout can empty the map it is read from"
        );

        let folder = tempfile::tempdir().unwrap();
        let web_clone = a_clone_op(&mut app, dux_core::engine::CloneAskedBy::Browser);
        app.engine
            .worker_tx
            .send(a_finished_clone(
                web_clone.clone(),
                folder.path().join("web"),
                "web-agent",
            ))
            .expect("the engine's worker channel is open");
        app.drain_events();
        let added = |app: &App, name: &str| {
            app.engine
                .projects
                .iter()
                .filter(|p| p.path.ends_with(name))
                .count()
        };
        let driven = |recorded: &Arc<Mutex<Recorded>>| {
            recorded.lock().expect("not poisoned").clones_driven.clone()
        };
        assert_eq!(added(&app, "web"), 1, "the browser's clone is added once");
        assert_eq!(
            recorded.lock().expect("not poisoned").clone_handed_off,
            vec![web_clone.clone()],
            "the browser's clone dispatches one create, from the web layer"
        );
        assert!(
            !app.notes.create_agent_started_here,
            "the browser's agent was taken for this surface's"
        );

        // The browser's create is over, so this surface's can start.
        app.engine
            .clear_in_flight(&dux_core::engine::InFlightKey::CreateAgent);
        // One event the way the drain handles it, and no further: the create
        // this dispatches fails at once on a folder that is no repository, and
        // draining its failure would spend the flag this part checks.
        let own_clone = a_clone_op(&mut app, dux_core::engine::CloneAskedBy::OtherSurface);
        let reaction = app.engine.process_worker_event(a_finished_clone(
            own_clone,
            folder.path().join("own"),
            "own-agent",
        ));
        let routing = app.companion_routing();
        app.notify_companion(&reaction);
        app.apply_routed_reaction(reaction, &routing);
        assert_eq!(added(&app, "own"), 1, "this surface's clone is added here");
        assert_eq!(
            driven(&recorded),
            vec![web_clone],
            "the web layer drove a clone this surface started"
        );
        assert!(
            app.notes.create_agent_started_here,
            "the agent this surface's clone starts is this surface's"
        );
    }

    /// A web-owned follow-up mutated the workspace during the fanout, so this
    /// surface has to rebuild even though it ran no arm of its own.
    ///
    /// The inline project add writes `engine.projects` from inside the fanout, and
    /// the change never travels through this surface's own event stream. While the
    /// duplicate arm existed it happened to rebuild the sidebar as a side effect of
    /// the bug; with the duplicate gone something has to say so deliberately.
    #[test]
    fn a_web_owned_followup_that_mutated_the_workspace_refreshes_the_sidebar() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        {
            let mut recorded = recorded.lock().expect("not poisoned");
            recorded.fanout_consumes_ops = true;
            // The service iteration itself reports NOTHING: the mutation happened
            // during the drain, which is the case this test is about.
            recorded.mutated_next = false;
        }
        let op = dux_core::engine::status_op("Adding…".to_string()).resolve_in_handler(
            |_o: &dux_core::engine::WebAddProjectOutcome| dux_core::engine::Final::info("done"),
        );
        let id = op.id().to_string();
        app.engine
            .pending_web_add_project_ops
            .insert(id.clone(), op);
        app.rebuild_left_items();
        // The observable for "the post-mutation refresh ran": it rebuilds the
        // sidebar and then repairs the cursor. Park the cursor out of range so a
        // refresh that did not happen leaves it there.
        app.selected_left = 99;

        let reaction = EventReaction::AddProjectAfterBranchCheckout {
            path: "/tmp/added-by-a-browser".to_string(),
            name: "added-by-a-browser".to_string(),
            target_branch: "main".to_string(),
            leading_branch: "main".to_string(),
            status_op_id: Some(id),
        };
        let routing = app.companion_routing();
        app.notify_companion(&reaction);
        app.apply_routed_reaction(reaction, &routing);
        app.service_companion();

        assert!(
            app.engine
                .projects
                .iter()
                .any(|p| p.id == "added-by-a-browser"),
            "the fake stands in for the web's inline add"
        );
        assert!(
            app.selected_left < app.left_items_cache.len().max(1),
            "a web-owned follow-up that mutated the workspace must trigger this surface's \
             post-mutation refresh; the cursor is still at {}",
            app.selected_left
        );
    }

    fn startup_command_saved(status_op_id: &str) -> EventReaction {
        EventReaction::ProjectPersistenceOutcome(Box::new(
            dux_core::engine::ProjectPersistenceOutcome {
                action: dux_core::worker::ProjectPersistenceAction::UpdateStartupCommand {
                    project_id: "p1".to_string(),
                    project_name: "p1-name".to_string(),
                    startup_command: Some("make setup".to_string()),
                },
                view: dux_core::engine::ProjectPersistenceView::StartupCommandUpdated {
                    project_name: "p1-name".to_string(),
                    startup_command: Some("make setup".to_string()),
                },
                status_op_id: Some(status_op_id.to_string()),
            },
        ))
    }

    /// A project setting a browser saved is the web layer's to mirror into
    /// config.toml and report: this surface neither writes the file a second
    /// time nor puts the browser's outcome on its status line, and it still
    /// refreshes its view of the project. Its own save it reports as before.
    #[test]
    fn a_browsers_project_save_is_not_written_or_reported_here() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        let config_path = app.engine.paths.config_path.clone();
        let config_before = std::fs::read(&config_path).ok();
        app.engine
            .pending_web_project_saves
            .insert("a-web-save".to_string());
        app.rebuild_left_items();
        app.selected_left = 99;

        let reaction = startup_command_saved("a-web-save");
        let routing = app.companion_routing();
        app.notify_companion(&reaction);
        app.apply_routed_reaction(reaction, &routing);
        app.service_companion();

        assert_eq!(
            app.status.message(),
            "",
            "a browser's save is not news here"
        );
        assert_eq!(
            std::fs::read(&config_path).ok(),
            config_before,
            "config.toml is the web layer's to write for a browser's save"
        );
        assert!(
            app.selected_left < app.left_items_cache.len().max(1),
            "the project list is still refreshed"
        );

        app.apply_reaction(startup_command_saved("a-tui-op"));
        assert!(
            app.status.message().contains("make setup"),
            "this surface's own save is reported here: {}",
            app.status.message()
        );
    }

    /// An agent that exits while this surface is the sweeper still reaches the
    /// companion, which is the only way a browser learns about it.
    ///
    /// The maintenance sweeps have one runner per process; while serving, that is
    /// this surface, so the web layer's own prune loop (the sole emitter of "Agent
    /// exited." and of the change gate a prune opens) never runs.
    #[test]
    fn the_maintenance_this_surface_swept_is_handed_to_the_companion() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        // The real drain, wired end to end. Staging an actual exit here would mean
        // a real child process; what has to be pinned is that the drain REPORTS
        // its sweeps at all, because the failure mode is a lane nobody calls.
        app.drain_events();

        assert_eq!(
            recorded.lock().expect("not poisoned").maintenance.len(),
            1,
            "the drain must hand its sweep results to the companion once per pass"
        );

        // And the payload is carried rather than flattened on the way through.
        app.note_companion_maintenance(&DrainedMaintenance {
            pruned: Vec::new(),
            foregrounds_changed: true,
        });
        let recorded = recorded.lock().expect("not poisoned");
        assert!(
            recorded.maintenance[1].foregrounds_changed,
            "a foreground change must cross the seam, or a browser waits for the backstop"
        );
    }

    /// Stopping while the bind pre-flight is still on its worker thread CANCELS
    /// the start, and writes nothing.
    ///
    /// The old guard only asked whether a listener was up, so a stop in this window
    /// was a no-op warning; the pre-flight then landed, started serving anyway, and
    /// persisted `serve_while_tui = true` over the answer the user had just given.
    #[test]
    fn stopping_during_the_pre_flight_cancels_it_and_persists_nothing() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        app.engine.config.server.serve_while_tui = false;
        app.start_background_server(BackgroundServerStart::UserRequest);
        assert!(app.serving.background_preflight_pending);

        app.stop_background_server();

        // The pre-flight's own listeners land afterwards; they must be dropped.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
        app.apply_background_server_preflight(
            Ok((vec![listener], vec!["http://127.0.0.1:0".to_string()])),
            None,
            dux_core::serve_log::StartupNotes::default(),
        );

        assert!(
            !app.background_server_is_serving(),
            "a cancelled start must not serve"
        );
        assert!(
            !app.engine.config.server.serve_while_tui,
            "a cancelled start must not rewrite the setting the user just turned off"
        );
        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("Cancelled"),
            "the keyed busy must resolve to an honest final: {message}"
        );
    }

    /// The same, arriving as a config reload rather than the palette command: a
    /// user who edits the file to turn the listener off while a start is in flight
    /// has still asked for no listener.
    #[test]
    fn a_reload_that_turns_it_off_during_the_pre_flight_cancels_it_too() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        app.engine.config.server.serve_while_tui = false;
        app.start_background_server(BackgroundServerStart::UserRequest);
        assert!(app.serving.background_preflight_pending);

        app.apply_serve_while_tui_setting(ServeWanted::Off);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
        app.apply_background_server_preflight(
            Ok((vec![listener], vec!["http://127.0.0.1:0".to_string()])),
            None,
            dux_core::serve_log::StartupNotes::default(),
        );

        assert!(
            !app.background_server_is_serving(),
            "the reload asked for no listener, so the landing pre-flight must not start one"
        );
        assert!(
            !app.engine.config.server.serve_while_tui,
            "and it must not write the setting back on"
        );
    }

    /// Asking for the listener again while a cancelled start is still binding
    /// wants it back: the landing pre-flight serves, by reload or by palette.
    #[test]
    fn wanting_it_again_during_a_cancelled_pre_flight_serves_after_all() {
        for by_reload in [true, false] {
            let mut app = test_app(default_bindings());
            let (companion, _recorded) = FakeCompanion::serving();
            app.companion = Some(companion);
            app.stop_background_server_quietly();
            app.engine.config.server.serve_while_tui = false;
            app.start_background_server(BackgroundServerStart::UserRequest);
            if by_reload {
                app.apply_serve_while_tui_setting(ServeWanted::Off);
                app.apply_serve_while_tui_setting(ServeWanted::On);
            } else {
                app.stop_background_server();
                app.start_background_server(BackgroundServerStart::UserRequest);
            }

            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
            app.apply_background_server_preflight(
                Ok((vec![listener], vec!["http://127.0.0.1:0".to_string()])),
                None,
                dux_core::serve_log::StartupNotes::default(),
            );

            assert!(app.background_server_is_serving(), "by_reload={by_reload}");
            assert!(
                app.engine.config.server.serve_while_tui,
                "by_reload={by_reload}"
            );
        }
    }

    /// A bind that lands after the settings it was made with changed (a
    /// reload that turned the listener off, changed the Tailscale mode, and
    /// turned it back on) is not what anyone now wants: it is dropped and the
    /// bind runs again with the current settings, and that one serves.
    #[test]
    fn a_bind_made_with_settings_since_changed_binds_again() {
        let mut app = test_app(default_bindings());
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.stop_background_server_quietly();
        app.engine.config.server.serve_while_tui = false;
        app.engine.config.server.port = 0;
        app.engine.config.server.tailscale = "auto".to_string();
        app.start_background_server(BackgroundServerStart::UserRequest);
        app.apply_serve_while_tui_setting(ServeWanted::Off);
        app.engine.config.server.tailscale = "no".to_string();
        app.apply_serve_while_tui_setting(ServeWanted::On);

        finish_a_start(&mut app, None);
        assert!(
            !app.background_server_is_serving(),
            "the stale bind must not serve"
        );
        assert!(
            app.serving.background_preflight_pending,
            "the bind runs again"
        );

        finish_a_start(&mut app, None);
        assert!(app.background_server_is_serving());
    }

    fn render_text(app: &mut App) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer().clone();
        let width = usize::from(buffer.area.width);
        buffer
            .content()
            .chunks(width)
            .map(|row| {
                row.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The server log, full-screen over the terminal UI: the last lines of
    /// `server.log` as the background server wrote them, then what it writes
    /// next, with Esc going back.
    #[test]
    fn view_server_log_shows_the_background_servers_lines_and_esc_returns() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let mut app = test_app(default_bindings());
        app.engine.config.server.log_viewer_lines = 3;
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        // The serve opened this file, whatever the reloaded config now says.
        let log = app.engine.paths.root.join("opened-at-start.log");
        recorded.lock().expect("not poisoned").server_log_path = Some(log.clone());
        app.engine.config.server.log_path = "server.log".to_string();
        std::fs::write(
            &log,
            "10:00:00 info client connected from 10.0.0.1\n\
             10:00:01 GET /api/v1/build 200 2ms\n\
             10:00:02 info client connected from 10.0.0.2\n\
             10:00:03 GET /api/v1/workspace 200 4ms\n",
        )
        .unwrap();

        app.execute_command("view-server-log").unwrap();
        assert!(app.server_log_viewer.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut screen = String::new();
        while Instant::now() < deadline {
            app.sync_server_log_viewer();
            screen = render_text(&mut app);
            if screen.contains("GET /api/v1/workspace 200 4ms") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            screen.contains("10:00:01 GET /api/v1/build 200 2ms"),
            "the last three lines open the viewer:\n{screen}"
        );
        assert!(
            !screen.contains("10.0.0.1"),
            "only the last three lines, not the whole file:\n{screen}"
        );

        // A line the server writes later arrives without reopening.
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        std::io::Write::write_all(&mut file, b"10:00:09 warn listener lost\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !screen.contains("listener lost") {
            app.sync_server_log_viewer();
            screen = render_text(&mut app);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(screen.contains("10:00:09 warn listener lost"), "{screen}");

        app.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(app.server_log_viewer.is_none(), "Esc returns");
    }

    /// With nothing serving there is no background log to follow: say so, and
    /// say where the file is.
    #[test]
    fn view_server_log_with_nothing_serving_says_so_and_opens_nothing() {
        let mut app = test_app(default_bindings());
        app.execute_command("view-server-log").unwrap();
        assert!(app.server_log_viewer.is_none());
        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert!(message.contains("start-background-server"), "{message}");
        assert!(message.contains("server.log"), "{message}");

        // Serving, but with no log open: nothing to follow, and it says why.
        let (companion, _recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.execute_command("view-server-log").unwrap();
        assert!(app.server_log_viewer.is_none());
        let (_, message) = app.status.most_recent_tui().expect("a status");
        assert!(message.contains("not writing"), "{message}");
    }

    /// The chip is the standing "there is a listener" signal first and a counter
    /// second, so it is there with nobody connected and grows a count when
    /// somebody is.
    #[test]
    fn the_serving_chip_says_where_it_serves_and_who_is_on_it() {
        let mut app = test_app(default_bindings());
        assert_eq!(
            app.serving_chip(),
            None,
            "nothing serving, nothing to say about a listener"
        );

        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        assert_eq!(
            app.serving_chip().as_deref(),
            Some("● serving :8080"),
            "serving with nobody on it still has to say a listener exists"
        );

        recorded.lock().expect("not poisoned").browsers = 1;
        assert_eq!(
            app.serving_chip().as_deref(),
            Some("● serving :8080 · 1 browser")
        );
        recorded.lock().expect("not poisoned").browsers = 3;
        assert_eq!(
            app.serving_chip().as_deref(),
            Some("● serving :8080 · 3 browsers")
        );

        app.stop_background_server_quietly();
        assert_eq!(
            app.serving_chip(),
            None,
            "a stopped serve leaves no chip behind, whatever the last count was"
        );
    }

    /// The port comes back from the addresses the serve actually bound, so an
    /// ephemeral port is reported as what it became. Anything the parse cannot
    /// vouch for leaves the chip saying only that it is serving.
    #[test]
    fn the_chips_port_is_read_back_from_the_served_addresses() {
        assert_eq!(
            serving_port_label(&["http://127.0.0.1:41337".to_string()]).as_deref(),
            Some(":41337")
        );
        assert_eq!(
            serving_port_label(&["http://[fd7a:115c:a1e0::1]:8080".to_string()]).as_deref(),
            Some(":8080"),
            "a bracketed IPv6 literal must not confuse the port off the end"
        );
        assert_eq!(
            serving_port_label(&["http://127.0.0.1:8080/".to_string()]).as_deref(),
            Some(":8080"),
            "a trailing slash is not part of the port"
        );
        assert_eq!(serving_port_label(&[]), None, "no address, no port");
        assert_eq!(
            serving_port_label(&["http://dux.example".to_string()]),
            None,
            "an address with no port must not report the host as one"
        );
        assert_eq!(
            serving_chip_label(crate::theme::DOT_GLYPH, None, 2),
            "● serving · 2 browsers",
            "an unreadable port drops the address, never the count"
        );
    }

    /// A serve that retired itself says so on the status line, not only in the log.
    ///
    /// The last thing the user was told is the address it was serving on. A
    /// required leg dying while that sentence is still on screen makes it a lie,
    /// and `dux.log` is not where anybody looks to find that out.
    fn tailscale_status(app: &App) -> String {
        app.status
            .most_recent_tui()
            .map_or_default(|(_, message)| message)
    }

    #[test]
    fn the_picker_opens_on_the_saved_mode_and_says_whether_it_will_apply_now() {
        let mut app = test_app(default_bindings());
        app.engine.config.server.tailscale = "no".to_string();

        app.open_set_tailscale_mode_prompt();
        match &app.prompt {
            PromptState::SetTailscaleMode(prompt) => {
                assert_eq!(prompt.current, dux_core::config::TailscaleMode::No);
                assert_eq!(prompt.options.len(), 3, "auto, yes and no");
                assert!(
                    prompt.options[prompt.selected].is_current,
                    "the picker opens on the saved mode"
                );
                assert!(!prompt.serving);
            }
            other => panic!("expected the Tailscale picker, got {other:?}"),
        }
        assert!(
            tailscale_status(&app).contains("the next time a listener starts"),
            "with nothing serving the picker must say the choice is for next time: {}",
            tailscale_status(&app)
        );
    }

    /// A chrome toggle's message describes the state the interface is in NOW,
    /// and there is only ever one current state to describe. Unkeyed, flipping a
    /// toggle twice would queue two descriptions and make the user read the
    /// superseded one first; on one key the newer replaces the older in place.
    #[test]
    fn chrome_hints_replace_each_other_rather_than_queueing_up() {
        let mut app = test_app(default_bindings());
        app.toggle_always_show_tab_strip();
        app.toggle_always_show_tab_strip();

        let message = app.status.message();
        assert!(
            message.contains("Always-show tab strip disabled"),
            "the line describes the state the second toggle left: {message}"
        );
        app.status.tick(
            std::time::Instant::now() + std::time::Duration::from_secs(3600),
            dux_core::statusline::BUSY_TIMEOUT,
        );
        assert!(
            app.status.most_recent_tui().is_none(),
            "and the superseded description is not queued behind it: {:?}",
            app.status.most_recent_tui()
        );
    }

    /// A modal's instruction is not news, it is a description of the modal in
    /// front of you, so it leaves with the modal. Left to expire on its own it
    /// would hold the line for a whole window and the outcome of the very act it
    /// was describing would queue behind it.
    #[test]
    fn a_modal_instruction_leaves_the_line_when_the_modal_closes() {
        let mut app = test_app(default_bindings());
        app.open_set_tailscale_mode_prompt();
        assert!(
            app.status.message().contains("Choose whether dux binds"),
            "the picker explains itself while it is open: {}",
            app.status.message()
        );

        app.close_top_overlay();
        assert!(
            !app.status.message().contains("Choose whether dux binds"),
            "a sentence about a closed modal is not on the line: {}",
            app.status.message()
        );
    }

    #[test]
    fn picking_a_mode_with_nothing_serving_saves_it_and_says_so() {
        let mut app = test_app(default_bindings());
        app.open_set_tailscale_mode_prompt();
        if let PromptState::SetTailscaleMode(prompt) = &mut app.prompt {
            prompt.selected = prompt
                .options
                .iter()
                .position(|o| o.mode == dux_core::config::TailscaleMode::No)
                .expect("no is one of the three");
        }

        app.apply_set_tailscale_mode();

        assert!(matches!(app.prompt, PromptState::None), "the picker closes");
        assert_eq!(
            app.engine.config.server.tailscale_mode(),
            dux_core::config::TailscaleMode::No,
            "the choice is saved whether or not anything is serving"
        );
        let status = tailscale_status(&app);
        assert!(
            status.contains("applies when a listener starts"),
            "{status}"
        );
    }

    #[test]
    fn picking_a_mode_while_serving_asks_the_companion_and_waits_for_its_answer() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);

        app.open_set_tailscale_mode_prompt();
        if let PromptState::SetTailscaleMode(prompt) = &mut app.prompt {
            assert!(
                prompt.serving,
                "a live listener is what the footer promises"
            );
            prompt.selected = prompt
                .options
                .iter()
                .position(|o| o.mode == dux_core::config::TailscaleMode::Yes)
                .expect("yes is one of the three");
        }
        app.apply_set_tailscale_mode();

        assert_eq!(
            recorded.lock().unwrap().tailscale_modes,
            vec![dux_core::config::TailscaleMode::Yes],
            "the serve is asked exactly once"
        );
        assert!(
            app.pending_tailscale_mode_op.is_some(),
            "a busy op stays open until the serve answers"
        );
        assert!(
            tailscale_status(&app).contains("Applying"),
            "the busy must say what is happening: {}",
            tailscale_status(&app)
        );

        // The answer lands on the worker lane and resolves the op.
        app.apply_tailscale_mode_outcome(
            dux_core::config::TailscaleMode::Yes,
            dux_core::config::TailscaleModeOutcome::Applied {
                bound: Some("100.64.0.5:8080".parse().unwrap()),
            },
        );
        assert!(app.pending_tailscale_mode_op.is_none());
        let status = tailscale_status(&app);
        assert!(status.contains("100.64.0.5:8080"), "{status}");
    }

    /// An answer that arrives with nobody waiting on it is a listener changing
    /// under the whole process, so it goes on the lane both surfaces drain rather
    /// than onto this status line alone.
    #[test]
    fn a_mode_answer_nobody_is_waiting_for_reaches_both_surfaces() {
        let mut app = test_app(default_bindings());
        assert!(app.pending_tailscale_mode_op.is_none());

        app.apply_tailscale_mode_outcome(
            dux_core::config::TailscaleMode::Yes,
            dux_core::config::TailscaleModeOutcome::Applied {
                bound: Some("100.64.0.5:8080".parse().unwrap()),
            },
        );

        let event = app.engine.worker_rx.try_recv().expect("a posted status");
        let dux_core::worker::WorkerEvent::PollerStatus(status) = event else {
            panic!("an orphaned mode answer rides the poller-status lane");
        };
        assert_eq!(
            status.key.as_deref(),
            Some(dux_core::tailscale::MODE_CHANGE_STATUS_KEY)
        );
        assert!(status.message.contains("100.64.0.5:8080"), "{status:?}");
    }

    #[test]
    fn a_mode_that_found_nothing_and_one_the_run_refuses_both_warn() {
        for (mode, outcome, needle) in [
            (
                dux_core::config::TailscaleMode::Yes,
                dux_core::config::TailscaleModeOutcome::NothingDetected,
                "No Tailscale address was found",
            ),
            (
                dux_core::config::TailscaleMode::Auto,
                dux_core::config::TailscaleModeOutcome::RefusedForcedNo,
                "--no-tailscale",
            ),
        ] {
            let mut app = test_app(default_bindings());
            let (companion, _recorded) = FakeCompanion::serving();
            app.companion = Some(companion);
            app.save_and_apply_tailscale_mode(mode);
            app.apply_tailscale_mode_outcome(mode, outcome);

            let (tone, message) = app.status.most_recent_tui().expect("a status");
            assert!(
                matches!(tone, dux_core::statusline::StatusTone::Warning),
                "{outcome:?} must warn, not inform"
            );
            assert!(message.contains(needle), "{message}");
            assert_eq!(
                app.engine.config.server.tailscale_mode(),
                mode,
                "the config value saves even when the listener refuses it"
            );

            // The same answer to a reload's own request leaves the reload
            // partial, with the refusal named, once it has come.
            let applied =
                dux_core::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() };
            ask_for_a_reload(&mut app, "ts-refused");
            app.ask_companion_for_tailscale_mode_for_reload(mode);
            app.engine.finish_config_reload_operations(&applied);
            assert_eq!(
                record_state(&app, "ts-refused"),
                dux_core::operations::OperationState::Running,
                "{outcome:?}: the listener has not answered"
            );
            app.apply_tailscale_mode_outcome(mode, outcome);
            assert_eq!(
                record_state(&app, "ts-refused"),
                dux_core::operations::OperationState::Partial,
                "{outcome:?}"
            );
            assert!(
                record_message(&app, "ts-refused").contains(needle),
                "{}",
                record_message(&app, "ts-refused")
            );

            // And one that worked leaves it as it was.
            ask_for_a_reload(&mut app, "ts-ok");
            app.ask_companion_for_tailscale_mode_for_reload(mode);
            app.engine.finish_config_reload_operations(&applied);
            app.apply_tailscale_mode_outcome(
                mode,
                dux_core::config::TailscaleModeOutcome::Applied { bound: None },
            );
            assert_eq!(
                record_state(&app, "ts-ok"),
                dux_core::operations::OperationState::Succeeded
            );
        }
    }

    #[test]
    fn stopping_the_serve_answers_a_tailscale_mode_request_it_can_no_longer_carry() {
        // The request is queued on the serve's runtime, which the stop tears
        // down, so nothing is ever going to answer it. Left open, its busy sits
        // there until the leak guard expires it.
        for stop in [
            "the palette's stop",
            "a reload that turns serve_while_tui off",
        ] {
            let mut app = test_app(default_bindings());
            let (companion, _recorded) = FakeCompanion::serving();
            app.companion = Some(companion);
            app.serving.background_wanted = true;
            app.engine.config.server.serve_while_tui = true;
            app.save_and_apply_tailscale_mode(dux_core::config::TailscaleMode::Yes);
            assert!(
                app.pending_tailscale_mode_op.is_some(),
                "{stop}: the request is in flight before the stop"
            );

            if stop == "the palette's stop" {
                app.stop_background_server();
            } else {
                app.apply_serve_while_tui_setting(ServeWanted::Off);
            }

            assert!(
                app.pending_tailscale_mode_op.is_none(),
                "{stop} must resolve the request rather than strand it"
            );
            assert!(
                !app.status
                    .snapshot()
                    .iter()
                    .any(|s| s.tone == dux_core::statusline::StatusTone::Busy.as_wire()),
                "{stop} must leave no busy open"
            );
        }
    }

    #[test]
    fn leaving_the_picker_writes_nothing() {
        let mut app = test_app(default_bindings());
        app.engine.config.server.tailscale = "auto".to_string();
        app.open_set_tailscale_mode_prompt();
        if let PromptState::SetTailscaleMode(prompt) = &mut app.prompt {
            prompt.selected = prompt
                .options
                .iter()
                .position(|o| o.mode == dux_core::config::TailscaleMode::No)
                .expect("no is one of the three");
        }

        app.cancel_prompt();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine.config.server.tailscale_mode(),
            dux_core::config::TailscaleMode::Auto,
            "moving the cursor is not choosing, and cancelling never saves"
        );
    }

    #[test]
    fn a_reload_that_changed_the_mode_routes_it_through_the_serve() {
        // The background mode's reload owner is this surface: the actor arm that
        // owns it for `dux server` and the flip has no control handle here.
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.serving.background_wanted = true;
        app.engine.config.server.tailscale = "auto".to_string();
        app.engine.config.server.serve_while_tui = true;

        let mut reloaded = app.engine.config.clone();
        reloaded.server.tailscale = "no".to_string();
        app.apply_reloaded_config(reloaded).expect("reload applies");

        assert_eq!(
            recorded.lock().unwrap().tailscale_modes,
            vec![dux_core::config::TailscaleMode::No],
            "a changed mode is applied to the running listener, not warned about"
        );
    }

    #[test]
    fn a_reload_that_left_the_mode_alone_asks_the_serve_for_nothing() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        app.serving.background_wanted = true;
        app.engine.config.server.tailscale = "auto".to_string();
        app.engine.config.server.serve_while_tui = true;

        let mut reloaded = app.engine.config.clone();
        // The same mode, retyped. Stopping and starting the listener for this
        // would be churn the user did not ask for.
        reloaded.server.tailscale = "  AUTO ".to_string();
        app.apply_reloaded_config(reloaded).expect("reload applies");

        assert!(
            recorded.lock().unwrap().tailscale_modes.is_empty(),
            "the same mode written differently is not a change"
        );
    }

    /// A serve that retires while a reload's mode request is queued on it can
    /// answer it no more. An answer it already sent wins; with none, the
    /// request is answered as not serving once the queue has been drained, and
    /// either way the reload ends rather than holding every later one.
    #[test]
    fn a_serve_that_retires_answers_a_queued_tailscale_mode_request() {
        for answered_first in [true, false] {
            let mut app = test_app(default_bindings());
            let (companion, recorded) = FakeCompanion::serving();
            app.companion = Some(companion);
            let applied =
                dux_core::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() };
            ask_for_a_reload(&mut app, "ts-retired");
            app.ask_companion_for_tailscale_mode_for_reload(dux_core::config::TailscaleMode::Yes);
            app.engine.finish_config_reload_operations(&applied);
            if answered_first {
                app.engine
                    .worker_tx
                    .send(WorkerEvent::TailscaleModeApplied {
                        mode: dux_core::config::TailscaleMode::Yes,
                        outcome: dux_core::config::TailscaleModeOutcome::Applied {
                            bound: Some("100.64.0.5:8080".parse().unwrap()),
                        },
                    })
                    .expect("channel send");
            }
            recorded.lock().expect("not poisoned").retirement_next =
                Some("The web UI stopped serving in the background.".to_string());

            app.service_companion();
            assert!(
                app.pending_tailscale_mode_op.is_some(),
                "answered_first={answered_first}: an answer may still be queued, so the \
                 retirement waits for the queue before answering for the serve"
            );
            app.drain_events();
            app.service_companion();

            assert!(app.pending_tailscale_mode_op.is_none(), "{answered_first}");
            assert_ne!(
                record_state(&app, "ts-retired"),
                dux_core::operations::OperationState::Running,
                "answered_first={answered_first}: the reload is over"
            );
        }
    }

    /// Asking for a mode with nothing serving has no serve to answer it, so
    /// the request is answered as not serving at once and leaves no busy open,
    /// for a reload's request as much as a direct one.
    #[test]
    fn a_mode_request_with_nothing_serving_is_answered_at_once() {
        let mut app = test_app(default_bindings());
        assert!(!app.background_server_is_serving());
        let applied =
            dux_core::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() };
        ask_for_a_reload(&mut app, "ts-idle");
        app.ask_companion_for_tailscale_mode_for_reload(dux_core::config::TailscaleMode::Yes);
        app.engine.finish_config_reload_operations(&applied);

        assert!(app.pending_tailscale_mode_op.is_none());
        assert!(
            !app.status
                .snapshot()
                .iter()
                .any(|s| s.tone == dux_core::statusline::StatusTone::Busy.as_wire()),
            "no busy is left open"
        );
        assert_ne!(
            record_state(&app, "ts-idle"),
            dux_core::operations::OperationState::Running,
            "the reload is over"
        );
    }

    #[test]
    fn a_self_retired_serve_warns_on_the_status_line() {
        let mut app = test_app(default_bindings());
        let (companion, recorded) = FakeCompanion::serving();
        app.companion = Some(companion);
        recorded.lock().expect("not poisoned").retirement_next = Some(
            "The web UI stopped serving in the background: the listener stopped accepting \
             connections. Use start-background-server to serve again."
                .to_string(),
        );

        app.service_companion();

        let (tone, message) = app
            .status
            .most_recent_tui()
            .expect("a retirement must reach the status line");
        assert_eq!(tone, StatusTone::Warning, "serving stopped is a warning");
        assert!(
            message.contains("stopped serving"),
            "the message must say what happened: {message}"
        );
        assert!(
            message.contains("start-background-server"),
            "and name the way back: {message}"
        );

        // A change a client with no connection here made through the serve (the
        // command line) raises its status on this line too.
        recorded.lock().expect("not poisoned").statuses_next =
            vec![dux_core::wire::WireStatus::new(
                "info",
                "Deleted agent \"feat\" from the command line.",
            )];
        app.service_companion();
        assert!(
            app.status
                .snapshot()
                .iter()
                .any(|status| status.message.contains("from the command line")),
            "the change's status reaches the line"
        );
    }

    /// A stop whose hand-over finished a command-line change and left no core
    /// behind still shows that change's status and refreshes this surface.
    #[test]
    fn a_handed_over_change_reaches_the_line_with_no_core_left() {
        let mut app = test_app(default_bindings());
        let (mut companion, recorded) = FakeCompanion::serving();
        companion.release(&mut app.engine);
        app.companion = Some(companion);
        assert!(!app.companion.as_ref().expect("installed").has_core());
        recorded.lock().expect("not poisoned").handed_over = ServiceOutcome {
            mutated: true,
            statuses: vec![dux_core::wire::WireStatus::new(
                "info",
                "Deleted agent \"feat\" from the command line.",
            )],
            ..ServiceOutcome::default()
        };

        app.service_companion();

        assert!(
            app.status
                .snapshot()
                .iter()
                .any(|status| status.message.contains("from the command line")),
            "the change's status reaches the line"
        );
        assert_eq!(
            recorded.lock().expect("not poisoned").serviced,
            0,
            "with no core, nothing is lent the engine"
        );
    }
}
