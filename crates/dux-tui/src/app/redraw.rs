//! The run loop's redraw gate: the loop polls at its usual cadence, but a full
//! `render` runs only when something it draws could have changed, or the
//! one-second backstop comes due.

use super::{App, CenterMode, CenterPart, FullscreenOverlay, PromptState, attention_blink_phase};
use crate::app::pty_ownership::PtyTakeoverCard;
use crate::numeric::u128_to_usize_wrapping;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A full redraw at least this often whatever the gate thinks, so a mutation
/// point that forgot to mark dirty costs a one-second lag, not a stuck screen.
pub(crate) const REDRAW_BACKSTOP: Duration = Duration::from_secs(1);

/// The phase of every wall-clock animation the renderer paints, each quantized
/// to its own frame interval; the gate compares phases rather than elapsed time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AnimationPhase {
    /// Index into [`crate::theme::SPINNER_FRAMES`].
    spinner: Option<usize>,
    /// The working cue's step at [`dux_core::working_cue::ELLIPSIS_STEP_MS`]: the
    /// state word and its ellipsis change on it, and neither has a glyph of its own.
    cue: Option<usize>,
    attention_on: Option<bool>,
    /// The modal refusal cue's own phase, false whenever the cue is not running.
    refusal_on: bool,
    /// The status line's countdown, in the whole seconds it shows.
    status_countdown: Option<u64>,
}

/// The per-row live state the sidebar reflects, packed into one byte so a tick
/// can tell a state change from output on a hidden pane.
const ROW_ACTIVE: u8 = 1 << 0;
const ROW_WORKING: u8 = 1 << 1;
const ROW_TYPING: u8 = 1 << 2;
const ROW_ATTENTION: u8 = 1 << 3;
const ROW_FAILED: u8 = 1 << 4;
const ROW_FAILED_UNSEEN: u8 = 1 << 5;

#[derive(Default)]
pub(crate) struct RedrawGate {
    pub(crate) dirty: bool,
    last_frame: Option<Instant>,
    phase: Option<AnimationPhase>,
    status_line: Option<(dux_core::statusline::StatusTone, String)>,
    /// The card over the shown pane. Ownership moves on the socket thread while
    /// nothing on this surface happens, so there is no mutation point to mark.
    takeover_card: Option<PtyTakeoverCard>,
    /// Every agent's pull-request revision summed; a revision only counts up, so
    /// the sum moves whenever any of them does, including from a browser.
    pr_revisions: u64,
    rows: HashMap<String, u8>,
    /// Frames actually drawn. Tests assert cadence against it.
    pub(crate) renders: u64,
    /// Iterations whose passthrough half ran, drawn or not.
    pub(crate) forwards: u64,
    /// The last draw failed, so a run of failures is reported once rather than
    /// every iteration.
    draw_failing: bool,
}

impl App {
    /// Something the renderer reads has changed; draw the next frame.
    pub(crate) fn mark_frame_dirty(&mut self) {
        self.redraw.dirty = true;
    }

    /// The center parts this frame draws, the focused one first. Derived from the
    /// state the render pass walks, so the two agree on what is on screen.
    pub(crate) fn drawn_parts(&self) -> Vec<CenterPart> {
        match self.fullscreen_overlay {
            FullscreenOverlay::StartupLog => Vec::new(),
            FullscreenOverlay::Agent | FullscreenOverlay::Terminal => vec![self.focused_part()],
            FullscreenOverlay::None => match self.center_mode {
                CenterMode::Agent => self.layout_parts(),
                CenterMode::Diff { .. } => Vec::new(),
            },
        }
    }

    /// The PTYs whose output is on screen.
    #[cfg(test)]
    pub(crate) fn visible_pty_ids(&self) -> Vec<String> {
        self.drawn_parts()
            .into_iter()
            .filter_map(|part| self.part_pty_id(part))
            .collect()
    }

    /// Whether a pane on screen holds grid changes the next snapshot would pick
    /// up; a non-consuming read, since the snapshot refresh inside the draw consumes.
    fn visible_pty_has_pending_output(&self) -> bool {
        self.drawn_parts().into_iter().any(|part| {
            self.part_client(part)
                .is_some_and(|client| client.has_output() && client.has_pending_output())
        })
    }

    /// The card over the drawn stack, if any. Every part of the center belongs to
    /// one row and a row has one driver, so the first part answers for all.
    fn drawn_takeover_card(&self) -> Option<PtyTakeoverCard> {
        self.drawn_parts()
            .into_iter()
            .find_map(|part| self.part_takeover_card(part))
    }

    /// Poll every PTY for activity and mark the frame dirty only for output on the
    /// pane on screen; output elsewhere reaches the screen through a row's state.
    pub(crate) fn note_visible_pty_output(&mut self) {
        self.engine.poll_pty_activity();
        if self.visible_pty_has_pending_output() {
            self.mark_frame_dirty();
        }
    }

    /// Re-derive the sidebar's per-row live state and report whether any of it
    /// moved; this is what turns output on a hidden pane into exactly one redraw.
    pub(crate) fn refresh_row_activity(&mut self) -> bool {
        let attention_enabled = self.engine.config.ui.attention_indicator;
        let engine = &self.engine;
        let rows = &mut self.redraw.rows;
        let mut changed = false;
        let mut live = 0usize;

        let mut record = |id: &str, flags: u8| match rows.get_mut(id) {
            Some(previous) if *previous == flags => {}
            Some(previous) => {
                *previous = flags;
                changed = true;
            }
            None => {
                rows.insert(id.to_string(), flags);
                changed = true;
            }
        };

        for session in &engine.sessions {
            let active = matches!(session.status, crate::model::SessionStatus::Active);
            let mut flags = 0;
            if active {
                flags |= ROW_ACTIVE;
            }
            let status = engine.session_status(&session.id);
            if status.working {
                flags |= ROW_WORKING;
            }
            if engine.session_is_typing(&session.id) {
                flags |= ROW_TYPING;
            }
            if attention_enabled && status.needs_you {
                flags |= ROW_ATTENTION;
            }
            if status.turn_failed() {
                flags |= ROW_FAILED;
            }
            if attention_enabled && status.turn_failed_unseen() {
                flags |= ROW_FAILED_UNSEEN;
            }
            record(&session.id, flags);
            live += 1;
        }
        for id in engine.companion_terminals.keys() {
            let mut flags = ROW_ACTIVE;
            if engine.terminal_is_working(id) {
                flags |= ROW_WORKING;
            }
            if engine.is_typing(id) {
                flags |= ROW_TYPING;
            }
            record(id, flags);
            live += 1;
        }

        if rows.len() != live {
            rows.retain(|id, _| {
                engine.sessions.iter().any(|session| &session.id == id)
                    || engine.companion_terminals.contains_key(id)
            });
            changed = true;
        }
        changed
    }

    /// Whether a row is working: the one flag the spinner glyph and the pulsing
    /// state word both fire on.
    fn any_row_working(&self) -> bool {
        self.engine.sessions.iter().any(|session| {
            matches!(session.status, crate::model::SessionStatus::Active)
                && self.engine.session_is_streaming(&session.id)
        }) || self
            .engine
            .companion_terminals
            .keys()
            .any(|id| self.engine.terminal_is_working(id))
    }

    /// Whether a spinner is painted anywhere: working rows, a provider with no
    /// output yet, or the project browser's listing. A frozen spinner reads as hung.
    fn spinner_cue_visible(&self) -> bool {
        if self.any_row_working() {
            return true;
        }
        if matches!(
            self.prompt,
            PromptState::BrowseProjects { loading: true, .. }
        ) {
            return true;
        }
        self.drawn_parts().into_iter().any(|part| {
            self.part_client(part)
                .is_some_and(|client| !client.has_output())
        })
    }

    /// Whether an attention glyph, of a need or of an unseen failure, is actually
    /// painted somewhere. Without this the blink phase would advance the gate on
    /// rows that carry no dot.
    fn attention_cue_visible(&self) -> bool {
        self.engine.config.ui.attention_indicator
            && self.engine.sessions.iter().any(|session| {
                let status = self.engine.session_status(&session.id);
                matches!(session.status, crate::model::SessionStatus::Active)
                    && (status.needs_you || status.turn_failed_unseen())
            })
    }

    fn animation_phase_at(&self, now: Instant) -> Option<AnimationPhase> {
        let elapsed = now.saturating_duration_since(self.start_time).as_millis();
        let phase = AnimationPhase {
            spinner: self.spinner_cue_visible().then(|| {
                u128_to_usize_wrapping(elapsed / crate::theme::SPINNER_FRAME_MS)
                    % crate::theme::SPINNER_FRAMES.len()
            }),
            cue: self.any_row_working().then_some(u128_to_usize_wrapping(
                elapsed / u128::from(dux_core::working_cue::ELLIPSIS_STEP_MS),
            )),
            attention_on: self
                .attention_cue_visible()
                .then(|| attention_blink_phase(elapsed)),
            refusal_on: self.refusal_blink_highlight(),
            status_countdown: self.status.showing_seconds_left(now),
        };
        let resting = phase.spinner.is_none()
            && phase.cue.is_none()
            && phase.attention_on.is_none()
            && !phase.refusal_on
            && phase.status_countdown.is_none();
        (!resting).then_some(phase)
    }

    /// Whether the run loop should draw this iteration. Consumes the dirty mark
    /// and re-stamps the gate, so it must be called exactly once per iteration.
    pub(crate) fn frame_needed(&mut self, now: Instant) -> bool {
        let phase = self.animation_phase_at(now);
        // Compared rather than marked: statuses are set from many call sites, and
        // this one value is all the line renders.
        let status_line = self.status.most_recent_tui();
        // Compared rather than marked: a browser claims or releases a pty on the
        // socket thread, so no path on this surface runs at all.
        let takeover_card = self.drawn_takeover_card();
        let pr_revisions = self
            .engine
            .pr_revision
            .values()
            .fold(0u64, |sum, revision| sum.wrapping_add(*revision));
        let needed = self.redraw.dirty
            || pr_revisions != self.redraw.pr_revisions
            || self.redraw.last_frame.is_none()
            || phase != self.redraw.phase
            || status_line != self.redraw.status_line
            || takeover_card != self.redraw.takeover_card
            || self
                .redraw
                .last_frame
                .is_some_and(|at| now.saturating_duration_since(at) >= REDRAW_BACKSTOP);
        if needed {
            self.redraw.dirty = false;
            self.redraw.phase = phase;
            self.redraw.status_line = status_line;
            self.redraw.takeover_card = takeover_card;
            self.redraw.pr_revisions = pr_revisions;
            self.redraw.last_frame = Some(now);
        }
        needed
    }

    /// The draw half of one run-loop iteration: one gate decision, and neither a
    /// skipped nor a failed draw skips the passthrough.
    pub(crate) fn draw_and_forward(&mut self, now: Instant, draw: impl FnOnce(&mut Self)) {
        if self.frame_needed(now) {
            draw(self);
        }
        self.redraw.forwards = self.redraw.forwards.wrapping_add(1);
        self.forward_host_passthrough();
    }

    /// Record a failed draw: the frame is owed again, and only the failure that
    /// starts a run is reported.
    pub(crate) fn note_draw_failed(&mut self) -> bool {
        // The gate consumed the mark for a frame that never landed.
        self.mark_frame_dirty();
        !std::mem::replace(&mut self.redraw.draw_failing, true)
    }

    /// Record a draw that landed. Returns whether it ended a run of failures.
    pub(crate) fn note_draw_succeeded(&mut self) -> bool {
        std::mem::replace(&mut self.redraw.draw_failing, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{default_bindings, test_app};
    use crate::app::text_input::TextInput;
    use crate::model::SessionSurface;
    use crossterm::event::Event;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn terminal() -> Terminal<TestBackend> {
        Terminal::new(TestBackend::new(120, 40)).expect("test terminal")
    }

    /// One run-loop iteration's draw half, with the clock injected: the gate
    /// decides, and `render` is what counts the frame.
    fn tick(app: &mut App, terminal: &mut Terminal<TestBackend>, now: Instant) {
        if app.frame_needed(now) {
            terminal.draw(|frame| app.render(frame)).expect("draw");
        }
    }

    fn app_at_rest() -> (App, Terminal<TestBackend>, Instant) {
        let mut app = test_app(default_bindings());
        let mut terminal = terminal();
        let start = Instant::now();
        // The first frame is never gated.
        tick(&mut app, &mut terminal, start);
        assert_eq!(app.redraw.renders, 1, "the first frame always draws");
        (app, terminal, start)
    }

    #[test]
    fn an_idle_tick_draws_nothing() {
        let (mut app, mut terminal, start) = app_at_rest();
        for step in 1..=20u64 {
            tick(
                &mut app,
                &mut terminal,
                start + Duration::from_millis(step * 33),
            );
        }
        assert_eq!(
            app.redraw.renders, 1,
            "nothing changed, so nothing after the first frame is drawn"
        );
    }

    #[test]
    fn a_key_event_draws_the_next_frame() {
        let (mut app, mut terminal, start) = app_at_rest();
        tick(&mut app, &mut terminal, start + Duration::from_millis(33));
        assert_eq!(app.redraw.renders, 1);

        app.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)));
        tick(&mut app, &mut terminal, start + Duration::from_millis(66));
        assert_eq!(app.redraw.renders, 2, "a keystroke draws");

        tick(&mut app, &mut terminal, start + Duration::from_millis(99));
        assert_eq!(app.redraw.renders, 2, "and the tick after it does not");
    }

    /// An agent's pull requests can change with no path on this surface
    /// running at all (a browser hides one while this process serves), so the
    /// gate watches their revision rather than waiting for a mark.
    #[test]
    fn a_pull_request_change_draws_the_next_frame() {
        let (mut app, mut terminal, start) = app_at_rest();
        *app.engine
            .pr_revision
            .entry("session-1".to_string())
            .or_default() += 1;
        tick(&mut app, &mut terminal, start + Duration::from_millis(33));
        assert_eq!(
            app.redraw.renders, 2,
            "the pull requests moved, so it draws"
        );
        tick(&mut app, &mut terminal, start + Duration::from_millis(66));
        assert_eq!(app.redraw.renders, 2, "and only once");
    }

    #[test]
    fn a_resize_draws_immediately() {
        let (mut app, mut terminal, start) = app_at_rest();
        app.handle_terminal_event(Event::Resize(100, 30));
        tick(&mut app, &mut terminal, start + Duration::from_millis(1));
        assert_eq!(app.redraw.renders, 2, "a resize is never deferred");
    }

    #[test]
    fn the_backstop_draws_once_a_second() {
        let (mut app, mut terminal, start) = app_at_rest();
        // A whole second of 33ms ticks, nothing changing.
        for step in 1..=30u64 {
            tick(
                &mut app,
                &mut terminal,
                start + Duration::from_millis(step * 33),
            );
        }
        assert_eq!(app.redraw.renders, 1, "990ms in, the backstop is not due");
        tick(
            &mut app,
            &mut terminal,
            start + Duration::from_millis(1_000),
        );
        assert_eq!(
            app.redraw.renders, 2,
            "a missed dirty mark costs a one-second lag, not a stuck screen"
        );
    }

    /// Draw one simulated second of 33ms polls and report the frames it cost.
    fn frames_per_simulated_second(app: &mut App, terminal: &mut Terminal<TestBackend>) -> u64 {
        let start = Instant::now();
        app.start_time = start;
        app.redraw.renders = 0;
        for step in 1..=30u64 {
            tick(app, terminal, start + Duration::from_millis(step * 33));
        }
        app.redraw.renders
    }

    #[test]
    fn a_spinning_row_draws_at_the_spinner_cadence_not_the_poll_cadence() {
        let (mut app, mut terminal, _start) = app_at_rest();
        // A spinner with no working cue beside it: the project browser's listing.
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: std::path::PathBuf::from("/tmp"),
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

        let drawn = frames_per_simulated_second(&mut app, &mut terminal);
        let spinner_rate = 1_000
            / u64::try_from(crate::theme::SPINNER_FRAME_MS)
                .expect("a frame period in milliseconds fits in a u64");
        assert!(
            drawn.abs_diff(spinner_rate) <= 2,
            "a second of spinner must cost about {spinner_rate} frames, not 30; drew {drawn}"
        );
    }

    /// Put the fixture's only session into the working state: Active, with
    /// streaming keyed by TAB id (the session's slot tab is the only tab it has).
    fn make_the_row_work(app: &mut App) {
        app.engine.sessions[0].status = crate::model::SessionStatus::Active;
        app.engine
            .pty_activity
            .insert("session-1-slot".to_string(), Instant::now());
        assert!(app.any_row_animating(), "the row must be animating");
    }

    #[test]
    fn a_working_row_draws_at_the_spinner_cadence() {
        let (mut app, mut terminal, _start) = app_at_rest();
        // A streaming agent carries the spinner AND the working cue, and the
        // spinner is the faster of the two, so it sets the pace.
        make_the_row_work(&mut app);

        let drawn = frames_per_simulated_second(&mut app, &mut terminal);
        let spinner_rate = 1_000
            / u64::try_from(crate::theme::SPINNER_FRAME_MS)
                .expect("a frame period in milliseconds fits in a u64");
        assert!(
            drawn.abs_diff(spinner_rate) <= 2,
            "a working row must draw at the spinner's cadence of about \
             {spinner_rate} frames a second; drew {drawn}"
        );
    }

    #[test]
    fn the_working_cue_advances_two_and_a_half_times_a_second() {
        let (mut app, _terminal, start) = app_at_rest();
        make_the_row_work(&mut app);
        // The cue is the pulsing state word and its ellipsis: no glyph of its
        // own, so its step IS its frame interval. Sampled across one simulated
        // second at the poll cadence, it must advance at 2.5 frames a second.
        let steps: Vec<Option<usize>> = (0..30u64)
            .map(|step| {
                app.animation_phase_at(start + Duration::from_millis(step * 33))
                    .expect("a working row animates")
                    .cue
            })
            .collect();
        assert!(steps.iter().all(Option::is_some), "the cue must be present");
        let advances = steps.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert_eq!(
            advances,
            2,
            "the cue must advance every {}ms, not every frame; saw {advances} \
             advances in a second",
            dux_core::working_cue::ELLIPSIS_STEP_MS
        );
    }

    #[test]
    fn a_resting_row_carries_no_working_cue() {
        let (app, _terminal, start) = app_at_rest();
        assert!(
            app.animation_phase_at(start).is_none(),
            "nothing on screen animates, so there is no phase at all"
        );
    }

    #[test]
    fn output_on_the_visible_pane_marks_the_frame_and_a_hidden_pane_does_not() {
        let (mut app, _terminal, _start) = app_at_rest();
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let (terminal_id, _) = app
            .engine
            .create_companion_terminal("session-1", 24, 80)
            .expect("companion terminal");
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some(terminal_id.clone());
        assert_eq!(
            app.visible_pty_ids().first().map(String::as_str),
            Some(terminal_id.as_str()),
            "the selected terminal is the pane on screen"
        );

        // Settle whatever the spawn itself painted, so the write below is the
        // change under test.
        app.note_visible_pty_output();
        app.refresh_snapshot_buf();
        app.redraw.dirty = false;

        app.engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal is live")
            .client
            .write_bytes(b"hello\n")
            .expect("write to terminal");

        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.redraw.dirty {
            assert!(
                Instant::now() < deadline,
                "output on the visible pane never marked the frame"
            );
            std::thread::sleep(Duration::from_millis(10));
            app.note_visible_pty_output();
        }

        // The same PTY with nothing of it on screen: its output is not a redraw.
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        assert_eq!(app.visible_pty_ids(), Vec::<String>::new());
        app.redraw.dirty = false;
        app.engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal is live")
            .client
            .write_bytes(b"more\n")
            .expect("write to terminal");
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            app.note_visible_pty_output();
        }
        assert!(
            !app.redraw.dirty,
            "output nobody can see must not cost a frame"
        );
    }

    #[test]
    fn a_hidden_rows_working_state_costs_exactly_one_frame() {
        let (mut app, mut terminal, start) = app_at_rest();
        app.engine.sessions[0].status = crate::model::SessionStatus::Active;
        app.refresh_row_activity();
        assert!(!app.refresh_row_activity(), "the fixture starts settled");

        // Output on a pane nobody is looking at still moves the row into
        // "working", which the sidebar shows: one frame, then quiet.
        app.engine
            .pty_activity
            .insert("session-1-slot".to_string(), Instant::now());
        assert!(
            app.refresh_row_activity(),
            "the sidebar's working state changed"
        );
        app.mark_frame_dirty();
        tick(&mut app, &mut terminal, start + Duration::from_millis(33));
        assert_eq!(app.redraw.renders, 2);

        app.engine
            .pty_activity
            .insert("session-1-slot".to_string(), Instant::now());
        assert!(
            !app.refresh_row_activity(),
            "still working: nothing the sidebar shows has changed"
        );
    }

    /// A failed turn a hidden tab's CLI reports moves its row with no output on
    /// screen: one frame.
    #[test]
    fn a_reported_failure_on_a_hidden_row_costs_exactly_one_frame() {
        let (mut app, _terminal, _start) = app_at_rest();
        app.engine.sessions[0].status = crate::model::SessionStatus::Active;
        app.refresh_row_activity();
        assert!(!app.refresh_row_activity(), "the fixture starts settled");

        let script = "printf '\\033]7501;state=error\\007'; sleep 5";
        let client = dux_core::pty::PtyClient::spawn_with_env(
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            std::path::Path::new("."),
            5,
            40,
            100,
            &[],
        )
        .expect("spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.program_status().is_empty() {
            assert!(Instant::now() < deadline, "no report arrived");
            std::thread::sleep(Duration::from_millis(5));
        }
        app.engine
            .providers
            .insert(dux_core::ids::TabId::new("session-1-slot"), client);
        app.engine.poll_agent_signals();
        assert!(
            app.refresh_row_activity(),
            "the row's failed turn is a change the sidebar shows"
        );
        assert!(!app.refresh_row_activity(), "and only once");
    }

    /// The blink's frames are asked for while a failure nobody has looked at is
    /// painted, and not for one already looked at or with the indicator off.
    #[test]
    fn an_unseen_failure_asks_for_the_blink_and_a_seen_one_does_not() {
        use dux_core::engine::tab_status::TurnFailure;
        let (mut app, _terminal, start) = app_at_rest();
        app.engine.sessions[0].status = crate::model::SessionStatus::Active;
        let blink = |app: &App| {
            app.animation_phase_at(start + Duration::from_millis(100))
                .and_then(|phase| phase.attention_on)
        };
        assert_eq!(blink(&app), None);

        crate::app::test_support::report_a_failed_turn(
            &mut app,
            "session-1-slot",
            TurnFailure::Seen,
        );
        assert_eq!(blink(&app), None, "a failure looked at paints no dot");

        crate::app::test_support::report_a_failed_turn(
            &mut app,
            "session-1-slot",
            TurnFailure::Unseen,
        );
        assert!(blink(&app).is_some(), "the dot is painted, so it blinks");

        app.engine.config.ui.attention_indicator = false;
        assert_eq!(blink(&app), None, "with the indicator off it is looked at");
    }

    /// A block counts only once it has lasted, with no output, key or other event
    /// after it: the tick that finds it lasted marks the frame, and it draws.
    #[test]
    fn a_block_that_lasted_draws_on_the_tick_that_finds_it() {
        let (mut app, mut terminal, _start) = app_at_rest();
        app.engine.config.ui.attention_indicator = true;
        app.engine.sessions[0].status = crate::model::SessionStatus::Active;
        let script = "printf '\\033]7501;state=blocked:kind=permission\\007'; sleep 5";
        let client = dux_core::pty::PtyClient::spawn_with_env(
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            std::path::Path::new("."),
            5,
            40,
            100,
            &[],
        )
        .expect("spawn");
        let reported = Instant::now();
        while client.program_status().is_empty() {
            assert!(
                reported.elapsed() < Duration::from_secs(10),
                "no report arrived"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        app.engine
            .providers
            .insert(dux_core::ids::TabId::new("session-1-slot"), client);
        loop {
            assert!(
                reported.elapsed() < Duration::from_secs(5),
                "the block never needed the person"
            );
            app.run_tick_work();
            if app.engine.session_status("session-1").needs_you {
                break;
            }
            tick(&mut app, &mut terminal, Instant::now());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(reported.elapsed() >= dux_core::engine::tab_status::BLOCKED_SETTLE);
        let renders = app.redraw.renders;
        assert!(
            app.redraw.dirty,
            "the tick that found the block marked the frame"
        );
        assert_ne!(
            app.redraw.rows.get("session-1").copied().unwrap_or(0) & ROW_ATTENTION,
            0,
            "for a row that needs the person"
        );
        tick(&mut app, &mut terminal, Instant::now());
        assert_eq!(app.redraw.renders, renders + 1, "and it draws");
    }

    #[test]
    fn a_status_message_draws_the_next_frame() {
        let (mut app, mut terminal, start) = app_at_rest();
        app.set_error("something the user must read");
        tick(&mut app, &mut terminal, start + Duration::from_millis(33));
        assert_eq!(app.redraw.renders, 2, "a new status takes the line");
        tick(&mut app, &mut terminal, start + Duration::from_millis(66));
        assert_eq!(app.redraw.renders, 2);
    }

    #[test]
    fn a_countdown_draws_when_its_second_changes_and_not_between() {
        let (mut app, mut terminal, start) = app_at_rest();
        app.status.set_clear_after(Duration::from_secs(6));
        app.status.set(
            start,
            None,
            dux_core::statusline::StatusTone::Info,
            "counting down",
        );
        tick(&mut app, &mut terminal, start + Duration::from_millis(33));
        assert_eq!(app.redraw.renders, 2, "the message takes the line");
        tick(&mut app, &mut terminal, start + Duration::from_millis(600));
        assert_eq!(app.redraw.renders, 2, "still 6s");
        tick(&mut app, &mut terminal, start + Duration::from_millis(1000));
        assert_eq!(app.redraw.renders, 3, "5s");
        tick(&mut app, &mut terminal, start + Duration::from_millis(1500));
        assert_eq!(app.redraw.renders, 3, "still 5s");
    }

    #[test]
    fn a_repaint_that_reports_no_content_change_still_draws() {
        let (mut app, _terminal, _start) = app_at_rest();
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let (terminal_id, _) = app
            .engine
            .create_companion_terminal("session-1", 24, 80)
            .expect("companion terminal");
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some(terminal_id.clone());

        app.engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal is live")
            .client
            .write_bytes(b"hello\n")
            .expect("write to terminal");
        // The tty echoes the typed line and `cat` then copies it: two pieces of
        // output, and the second must be in the grid before the poll below.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = app
                .selected_terminal_surface_client()
                .expect("terminal is live")
                .visible_text_excerpt(24);
            if text.lines().filter(|line| line.contains("hello")).count() >= 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "waited for both the echo and cat's copy of the line, saw: {text:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // A cursor move, a resized child's repaint burst: the grid has changes
        // to show, and the activity stamp the row indicators use reports none.
        app.engine.poll_pty_activity();
        app.engine.pty_activity.clear();
        app.redraw.dirty = false;
        app.selected_terminal_surface_client()
            .expect("terminal is live")
            .mark_dirty();
        app.note_visible_pty_output();
        assert!(
            app.redraw.dirty,
            "the pane on screen has something new to show"
        );
        assert!(
            !app.engine.pty_activity.contains_key(&terminal_id),
            "and it is not the activity stamp that said so"
        );
    }

    /// A browser claiming or releasing the shown pty happens on the socket
    /// thread: no path on this surface runs, and the card that appears is the
    /// only thing telling the user why their keystrokes stopped landing.
    #[test]
    fn a_browser_claiming_the_shown_pty_draws_the_next_frame() {
        let (mut app, mut terminal, start) = app_at_rest();
        let (companion, _recorded, seat) =
            crate::app::background_server::tests::FakeCompanion::serving_with_ownership();
        app.companion = Some(companion);
        app.engine.config.terminal.command = "cat".to_string();
        app.engine.config.terminal.args = Vec::new();
        let (terminal_id, _) = app
            .engine
            .create_companion_terminal("session-1", 24, 80)
            .expect("companion terminal");
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some(terminal_id.clone());
        app.claim_launched_pty(&terminal_id);

        // Get the pane past its "starting…" spinner, so the only thing left that
        // can draw is the card.
        app.engine
            .companion_terminals
            .get(&terminal_id)
            .expect("terminal is live")
            .client
            .write_bytes(b"hello\n")
            .expect("write to terminal");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app
            .selected_terminal_surface_client()
            .expect("terminal is live")
            .has_output()
        {
            assert!(Instant::now() < deadline, "the child never echoed");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.animation_phase_at(start),
            None,
            "nothing on this screen animates"
        );

        // Settle the gate with this surface driving and no card over the pane.
        tick(&mut app, &mut terminal, start + Duration::from_millis(33));
        let settled = app.redraw.renders;
        tick(&mut app, &mut terminal, start + Duration::from_millis(66));
        assert_eq!(app.redraw.renders, settled, "the gate is settled");

        let browser = seat.owners.next_conn_id();
        seat.owners.claim(&terminal_id, browser);
        assert!(seat.owners.is_owner(&terminal_id, browser));
        tick(&mut app, &mut terminal, start + Duration::from_millis(99));
        assert_eq!(
            app.redraw.renders,
            settled + 1,
            "the card appearing must draw on the next tick, not wait for the backstop"
        );

        // And releasing it changes the card's sentence to the unowned one.
        seat.owners.release_all(browser);
        tick(&mut app, &mut terminal, start + Duration::from_millis(132));
        assert_eq!(
            app.redraw.renders,
            settled + 2,
            "the card becoming the unowned one must draw too"
        );
    }

    /// The run loop's contract: one gate decision per iteration, and a skipped
    /// draw is not a skipped iteration.
    #[test]
    fn a_skipped_draw_still_forwards_the_hosts_passthrough() {
        let (mut app, mut terminal, start) = app_at_rest();
        let forwards = app.redraw.forwards;

        let mut drew = false;
        app.draw_and_forward(start + Duration::from_millis(33), |app| {
            drew = true;
            terminal.draw(|frame| app.render(frame)).expect("draw");
        });
        assert!(!drew, "nothing changed, so the frame is skipped");
        assert_eq!(
            app.redraw.forwards,
            forwards + 1,
            "a skipped draw is not a skipped iteration"
        );

        app.mark_frame_dirty();
        app.draw_and_forward(start + Duration::from_millis(66), |app| {
            drew = true;
            terminal.draw(|frame| app.render(frame)).expect("draw");
        });
        assert!(drew, "a marked frame draws");
        assert_eq!(app.redraw.forwards, forwards + 2);

        // One decision per iteration: the mark is consumed by the call that
        // acted on it, so a second ask at the same instant answers no.
        app.mark_frame_dirty();
        let now = start + Duration::from_millis(99);
        assert!(app.frame_needed(now));
        assert!(
            !app.frame_needed(now),
            "the gate is consuming, so it must be asked exactly once per iteration"
        );
    }

    /// A draw that fails is still an iteration: the passthrough runs, the frame
    /// is owed again, and a run of failures is reported once rather than once
    /// per iteration.
    #[test]
    fn a_failed_draw_still_carries_the_iteration_and_reports_once() {
        let (mut app, _terminal, start) = app_at_rest();
        let forwards = app.redraw.forwards;
        let mut reported = Vec::new();
        for tick in 1..=3 {
            app.mark_frame_dirty();
            app.draw_and_forward(start + Duration::from_millis(33 * tick), |app| {
                reported.push(app.note_draw_failed());
            });
        }
        assert_eq!(reported, [true, false, false]);
        assert_eq!(app.redraw.forwards, forwards + 3);
        assert!(
            app.frame_needed(start + Duration::from_millis(200)),
            "the frame that never landed is drawn again"
        );
        assert!(app.note_draw_succeeded(), "the run of failures ended");
        assert!(!app.note_draw_succeeded());
        assert!(app.note_draw_failed(), "a new run is reported again");
    }
}
