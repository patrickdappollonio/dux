//! PTY scrollback: the scroll offset, scroll mode, and the selections that
//! drift when the view moves under them.

use super::{App, CenterPart, InputTarget};
use crate::keybindings::Action;
use dux_core::ids::TabIdRef;
use dux_core::pty::ScrollDirection;

impl App {
    pub(super) fn scroll_pty(&mut self, direction: ScrollDirection, amount: usize) {
        let Some(provider) = self.selected_terminal_surface_client() else {
            return;
        };
        provider.scroll(direction, amount);
        self.note_user_scroll();
    }

    pub(crate) fn reset_pty_scrollback(&mut self) {
        self.reset_part_scrollback(self.focused_part());
    }

    /// Snap `part` back to its live edge.
    pub(crate) fn reset_part_scrollback(&mut self, part: CenterPart) {
        if let Some(provider) = self.part_client(part) {
            provider.set_scrollback(0);
        }
        // A snap to the live edge is a user action, so scroll mode ends here without
        // a status message, scoped to the surface whose offset was just zeroed.
        if let Some(id) = self.part_pty_id(part) {
            self.scroll_mode.remove(&id);
        }
        self.note_selection_survives_own_scroll(part);
    }

    pub(super) fn set_pty_scrollback_max(&mut self) {
        if let Some(provider) = self.selected_terminal_surface_client() {
            provider.set_scrollback(usize::MAX);
        }
        self.note_user_scroll();
    }

    /// Record where a user scroll gesture left the grid: above the live edge
    /// enters scroll mode, at it leaves silently. This is the only place the mode is
    /// entered, so the offset sample describes the user's gesture, not the child's output.
    pub(crate) fn note_user_scroll(&mut self) {
        let Some(id) = self.selected_terminal_surface_id() else {
            return;
        };
        let scrolled = self
            .selected_terminal_surface_client()
            .is_some_and(|p| p.scrollback_offset() > 0);
        if scrolled {
            self.scroll_mode.insert(id);
        } else {
            self.scroll_mode.remove(&id);
        }
        self.note_selection_survives_own_scroll(self.focused_part());
    }

    /// Whether the selected terminal surface is in scroll mode, which is what
    /// gates keystroke forwarding, the hint-bar cue and the badge.
    pub(crate) fn scroll_mode_active(&self) -> bool {
        self.part_scroll_mode_active(self.focused_part())
    }

    /// Whether `part`'s pty is in scroll mode.
    pub(crate) fn part_scroll_mode_active(&self, part: CenterPart) -> bool {
        self.part_pty_id(part)
            .is_some_and(|current| self.scroll_mode.contains(&current))
    }

    /// End scroll mode out loud when the child pulled the grid back to the live edge
    /// (alternate screen, erased history, full reset, or a resize), naming what
    /// happened and how to scroll back. Only the parts on screen are reconciled.
    pub(crate) fn reconcile_scroll_mode(&mut self) {
        if self.scroll_mode.is_empty() {
            return;
        }
        // Surfaces the user scrolled that are gone drop scroll mode quietly; doing
        // it now keeps a relaunch under the same id from inheriting a stale mode.
        let stale: Vec<String> = self
            .scroll_mode
            .iter()
            .filter(|id| {
                !self.engine.providers.contains_key(TabIdRef::new(id))
                    && !self.engine.companion_terminals.contains_key(*id)
            })
            .cloned()
            .collect();
        for id in stale {
            self.scroll_mode.remove(&id);
        }

        for part in self.drawn_parts() {
            self.reconcile_part_scroll_mode(part);
        }
    }

    /// End `part`'s scroll mode out loud when its child pulled it back to the
    /// live edge. See [`Self::reconcile_scroll_mode`].
    fn reconcile_part_scroll_mode(&mut self, part: CenterPart) {
        let Some(current) = self.part_pty_id(part) else {
            return;
        };
        if !self.scroll_mode.contains(&current) {
            return;
        }
        match self
            .part_client(part)
            .map(dux_core::pty::PtyClient::scrollback_offset)
        {
            // No client behind the part: nothing to be in scroll mode over.
            None => {
                self.scroll_mode.remove(&current);
                return;
            }
            Some(offset) if offset > 0 => return,
            Some(_) => {}
        }
        self.scroll_mode.remove(&current);
        let up = self.bindings.label_for(Action::ScrollPageUp);
        let typing = if part == self.focused_part()
            && matches!(
                self.input_target,
                InputTarget::Agent | InputTarget::Terminal
            ) {
            " Your keystrokes reach it again."
        } else {
            ""
        };
        self.set_warning(format!(
            "Scroll mode ended: this pane jumped back to its latest output (a \
             full-screen app, an erased history, a terminal reset, or a resize \
             of this window can all do it).{typing} Press \"{up}\" to scroll \
             back."
        ));
    }

    /// Retire a terminal selection whose text this can no longer FIND.
    ///
    /// `TerminalSelection::to_origin_row` corrects viewport rows by reading
    /// history growth as the grid's advancing bottom, which holds only while
    /// history can still grow. Once the ring is at capacity the two come apart
    /// (see the known limits on `to_origin_row`) and the correction under-counts
    /// silently, so a selection stamped at capacity survives only while the grid
    /// has not moved at all. Gated on saturation rather than on "output arrived",
    /// because below capacity the correction is exact and following the text
    /// through output is what the translation exists for.
    ///
    /// A scroll dux performed itself is not drift: its arithmetic is exact at any
    /// history depth, so the scroll paths re-stamp the selection through
    /// [`Self::note_selection_survives_own_scroll`]. The residual race is that
    /// the grid's dirty flag is one bit, so output landing between dux's scroll
    /// and its re-read is re-stamped along with it: a frame-wide window that
    /// fails toward keeping the selection.
    pub(crate) fn drop_drifted_selection(&mut self) {
        let Some(part) = self.terminal_selection.as_ref().map(|sel| sel.part) else {
            return;
        };
        let snapshot = self.part_snapshots.get(part);
        let live_cols = snapshot.buf.cols;
        let live_generation = snapshot.generation;
        let drifted = self.terminal_selection.as_ref().is_some_and(|sel| {
            // A width change reflows the grid at any depth, so it retires the
            // selection; a height-only change translates exactly and follows its text.
            sel.origin.grid_size.1 != live_cols
                || (sel.origin.history_saturated && sel.origin.grid_generation != live_generation)
        });
        if drifted {
            self.terminal_selection = None;
        }
    }

    /// Re-stamp the selection against the grid dux's own scroll of `part`
    /// produced, so that scroll does not read as drift. A selection in the
    /// other part was not moved by this scroll, so it keeps the origin it was
    /// stamped with and the drift check sees what the output did to it. See
    /// [`Self::drop_drifted_selection`].
    pub(crate) fn note_selection_survives_own_scroll(&mut self, part: CenterPart) {
        if self.terminal_selection.as_ref().map(|sel| sel.part) != Some(part) {
            return;
        }
        // Consume the rebuild this scroll caused, then adopt its generation.
        self.refresh_part_snapshot(part);
        let generation = self.part_snapshots.get(part).generation;
        if let Some(sel) = &mut self.terminal_selection {
            sel.origin.grid_generation = generation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::test_support::*;
    use crate::app::{FocusPane, FullscreenOverlay, PromptState};
    use crate::model::SessionSurface;
    use crate::pty::PtyClient;
    use crossterm::event::{KeyCode, KeyModifiers};
    use dux_core::ids::TabId;
    use ratatui::layout::Rect;
    use std::fmt::Write as _;

    /// A user scroll is not drift, even at capacity: its arithmetic is exact
    /// (the offset moves, the text moves with it). Only the grid moving under
    /// dux counts, so dux re-stamps the selection against the frame produced by
    /// its OWN scrolls. Without that, "scroll back, select, scroll a bit more"
    /// would lose the selection on every long-running agent.
    #[test]
    fn a_users_own_scroll_does_not_count_as_drift_at_capacity() {
        let mut app = app_with_saturated_scrollback();

        app.scroll_pty(crate::app::ScrollDirection::Up, 2);
        app.refresh_snapshot_buf();
        app.drop_drifted_selection();

        assert_eq!(
            app.terminal_selection_text(),
            "L30",
            "the user's own scroll must keep the selection on its text"
        );
    }

    /// The selection names the part it lives in, so the re-stamp after dux's own
    /// scroll has to read THAT part's counter, not the focused one's.
    #[test]
    fn an_own_scroll_restamps_the_selection_in_the_part_it_lives_in() {
        let mut app = app_with_saturated_scrollback();
        // A dock terminal holds the keyboard while the selection stays in the
        // agent above it.
        let dock_id = "dock-terminal".to_string();
        app.engine.companion_terminals.insert(
            dock_id.clone(),
            dux_core::model::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Standalone,
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn(
                    "sh",
                    &["-c".to_string(), "sleep 5".to_string()],
                    std::path::Path::new("."),
                    24,
                    80,
                    5,
                )
                .expect("spawn dock pty"),
                sort_order: 0,
                created_at: chrono::Utc::now(),
            },
        );
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some(dock_id);
        app.refresh_snapshot_buf();
        assert_ne!(
            app.part_snapshots.main.generation, app.part_snapshots.dock.generation,
            "test premise: the two parts must stand at different counters"
        );

        // dux resets the agent's scroll, which the selection lives in, while the
        // keyboard is on the dock.
        app.reset_part_scrollback(crate::app::CenterPart::Main);
        app.drop_drifted_selection();

        let selection = app.terminal_selection.as_ref().unwrap_or_else(|| {
            panic!("the agent's own reset must keep the selection in the agent")
        });
        assert_eq!(selection.part, crate::app::CenterPart::Main);
        assert_eq!(
            selection.origin.grid_generation, app.part_snapshots.main.generation,
            "the re-stamp must adopt the agent's counter, not the dock's"
        );
    }

    /// The re-stamp is scoped to the part that scrolled: a selection in the
    /// OTHER part whose text has moved under it is the drift check's to drop, so
    /// a snap of one part must not keep it alive.
    #[test]
    fn a_snap_of_the_other_part_leaves_a_drifted_selection_to_be_dropped() {
        let mut app = app_with_saturated_scrollback();
        // The output moves the text under the agent's selection.
        feed_until_row_present(&mut app, "M00\nM01\nM02\n", "M02");
        let dock = attach_dock_terminal(&mut app);
        assert_eq!(
            app.focused_part(),
            crate::app::CenterPart::Dock,
            "test premise: the surface whose scroll follows holds the keyboard"
        );

        // dux snaps the dock to its live edge, not the part the selection is in.
        app.reset_part_scrollback(crate::app::CenterPart::Dock);
        app.refresh_part_snapshot(crate::app::CenterPart::Main);
        app.drop_drifted_selection();

        assert!(
            app.terminal_selection.is_none(),
            "the dock's own scroll must not keep a selection the agent's output \
             moved under, and it still named {:?}",
            app.terminal_selection_text()
        );
        assert!(app.engine.companion_terminals.contains_key(&dock));
    }

    /// A wheel over the part without focus scrolls that part, so its selection
    /// has to be re-stamped against the frame the wheel produced, or the next
    /// drift check retires a selection the user never disturbed.
    #[test]
    fn a_wheel_over_the_unfocused_part_keeps_its_own_selection() {
        let mut app = app_with_saturated_scrollback();
        attach_dock_terminal(&mut app);
        assert_eq!(app.focused_part(), crate::app::CenterPart::Dock);
        // The layout the render publishes while the dock holds the keyboard: the
        // agent's grid is the part without it.
        app.mouse_layout.focused_term = Some(Rect::new(21, 1, 55, 8));
        app.mouse_layout.other_term = Some(Rect::new(21, 10, 55, 9));
        let over = app.mouse_layout.other_term.expect("the agent's grid");
        assert!(
            app.scroll_part_under(over.x + 1, over.y + 1, crate::app::ScrollDirection::Up),
            "the wheel lands on the part without focus"
        );
        app.refresh_part_snapshot(crate::app::CenterPart::Main);
        app.drop_drifted_selection();

        let selection = app.terminal_selection.as_ref().unwrap_or_else(|| {
            panic!("the agent's own wheel must keep the selection in the agent")
        });
        assert_eq!(selection.part, crate::app::CenterPart::Main);
        assert_eq!(
            selection.origin.grid_generation, app.part_snapshots.main.generation,
            "the re-stamp must adopt the agent's counter"
        );
    }

    /// A WIDTH change reflows the grid under the recorded rows at ANY history
    /// depth, so the selection has to be retired on a column change and not
    /// only at saturation. Before this, a selection quietly survived a resize
    /// and named whatever text landed on its rows.
    #[test]
    fn a_selection_is_retired_when_the_grid_is_narrowed_under_it() {
        let mut app = test_app(default_bindings());
        fill_and_select_l30(&mut app);
        let stamped = app
            .terminal_selection
            .as_ref()
            .expect("selection")
            .origin
            .grid_size;
        assert!(
            !app.terminal_selection
                .as_ref()
                .expect("selection")
                .origin
                .history_saturated,
            "test premise: this must be the BELOW-saturation regime, where the \
             generation check does not fire"
        );

        app.selected_terminal_surface_client()
            .expect("provider")
            .resize(stamped.0, stamped.1 - 10)
            .expect("resize");
        app.refresh_snapshot_buf();
        app.drop_drifted_selection();

        assert!(
            app.terminal_selection.is_none(),
            "a narrowed grid must retire the selection rather than translate it \
             onto arbitrary rows"
        );
    }

    /// The paired half: the ring capacity a selection is judged against is the
    /// one the PTY was SPAWNED with. Capacity is fixed when the emulator is
    /// built, so reading live config made a full ring read as unsaturated the
    /// moment someone raised the setting through a reload.
    #[test]
    fn saturation_is_judged_against_the_ptys_own_capacity_not_live_config() {
        let mut app = app_with_saturated_scrollback();
        // The setting the PTY was spawned under.
        app.engine.config.ui.agent_scrollback_lines = 5;
        assert!(
            app.snapshot_selection_origin().history_saturated,
            "test premise: the 5-line ring must be full"
        );

        // A live reload raises the setting. No running PTY hears about it, so
        // the ring is still full and the selection must still be retired.
        app.engine.config.ui.agent_scrollback_lines = 10_000;
        assert_eq!(
            app.selected_terminal_surface_client()
                .expect("provider")
                .scrollback_capacity(),
            5,
            "capacity is fixed at spawn; a config reload cannot move it"
        );
        assert!(
            app.snapshot_selection_origin().history_saturated,
            "the reload must not make a saturated ring read as unsaturated"
        );
    }

    /// The keyboard half: a real page-up keystroke, decoded from the host bytes
    /// by the interactive matcher, must leave the pane in scroll mode.
    #[test]
    fn a_real_page_up_key_enters_scroll_mode() {
        let mut app = app_with_history_at_the_live_edge();

        // The bytes the host sends for the bound scroll key, taken from the
        // bindings rather than typed in, so a rebind moves the test with the
        // app. This is the same table `interactive_patterns` matches against,
        // so these bytes take the production interactive route.
        let combo = app
            .bindings
            .first_key_reaching(Action::ScrollPageUp, |_| true)
            .expect("ScrollPageUp has a binding");
        let bytes = crate::keybindings::key_combination_to_bytes(&combo)
            .expect("the bound scroll key has a byte encoding");
        app.process_raw_input_bytes(&bytes);

        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "the key must have moved the view (otherwise this proves nothing)"
        );
        assert!(
            app.scroll_mode_active(),
            "a scroll key must ENTER scroll mode, or keystrokes keep reaching \
             the child while the pane sits frozen"
        );
    }

    /// The wheel half: the same guarantee for the mouse, through the SGR bytes
    /// crossterm's mouse capture actually delivers.
    #[test]
    fn a_real_wheel_scroll_enters_scroll_mode() {
        let mut app = app_with_history_at_the_live_edge();

        app.process_raw_input_bytes(WHEEL_UP_IN_PANE);

        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "the wheel must have moved the view (otherwise this proves nothing)"
        );
        assert!(
            app.scroll_mode_active(),
            "a wheel scroll must ENTER scroll mode, exactly as the keys do"
        );
    }

    #[test]
    fn scrolled_back_suppresses_regular_key_forwarding() {
        let mut app = app_with_scrolled_back_pty();
        // Feed a regular ASCII character 'x' (0x78): should be dropped.
        let result = app.process_raw_input_bytes(b"x");
        assert!(!result, "should not request exit");
        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "scrollback should remain engaged"
        );
    }

    /// Scroll mode keeps swallowing keystrokes (that is the decided behaviour,
    /// as in tmux copy mode), but it must no longer do it silently. The drop and
    /// the cue are asserted together on purpose: a cue that appears while input
    /// is quietly getting through, or a drop with no cue, are both the bug.
    ///
    /// "Reached the PTY" is read off `engine.pty_input`, which the forward path
    /// stamps only after bytes were actually written (see the tail of
    /// `process_raw_input_bytes`), so this is a real observation rather than an
    /// absence of a crash.
    #[test]
    fn scroll_mode_drops_the_keystroke_and_says_so() {
        let mut app = app_with_scrolled_back_pty();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.process_raw_input_bytes(b"x");
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a keystroke in scroll mode must not reach the PTY"
        );

        let cue = line_text(&app.scroll_mode_cue_line(200));
        assert!(
            cue.contains("keys are not reaching the agent"),
            "the cue must say the keys are going nowhere; got {cue:?}"
        );
        let live_edge = app.bindings.labels_for(Action::ScrollToBottom);
        assert!(
            cue.contains(&live_edge),
            "the cue must name the live-edge key {live_edge:?}; got {cue:?}"
        );
    }

    /// Every binding is user-configurable, so the cue has to resolve its label
    /// through `RuntimeBindings` rather than spelling a key out. Rebinding the
    /// live-edge key must change what the cue says.
    #[test]
    fn the_scroll_mode_cue_names_the_rebound_live_edge_key() {
        let app = test_app(bindings_with_overrides(&[(
            Action::ScrollToBottom,
            &["ctrl-alt-b"],
        )]));

        let cue = line_text(&app.scroll_mode_cue_line(200));
        let rebound = app.bindings.labels_for(Action::ScrollToBottom);
        assert_eq!(
            rebound, "Ctrl-Alt-b",
            "test setup: the rebind should produce a proper-cased label"
        );
        assert!(
            cue.contains(&rebound),
            "the cue must follow the rebind; got {cue:?}"
        );
        assert!(
            !cue.contains(" q "),
            "the default key must not be hardcoded into the cue; got {cue:?}"
        );
    }

    /// The cue REPLACES the whole hint line, so anything the hint line was the
    /// only place to say goes missing while the mode is on. That included the
    /// exit-interactive key: a user who scrolled back lost the sole on-screen
    /// reminder of how to leave interactive mode, in the one state where every
    /// other key is being swallowed.
    #[test]
    fn the_scroll_mode_cue_still_names_the_way_out_of_interactive_mode() {
        let app = test_app(default_bindings());

        let cue = line_text(&app.scroll_mode_cue_line(200));
        let exit = app.bindings.label_for(Action::ToggleFullscreen);
        assert!(
            !exit.is_empty(),
            "test premise: the fullscreen toggle must have a default key"
        );
        assert!(
            cue.contains(&exit),
            "the cue must keep naming the exit key {exit:?}; got {cue:?}"
        );
    }

    /// The hazard: the CHILD can pull the grid back to the
    /// live edge (measured: entering the alternate screen, erasing scrollback,
    /// or a full reset each leave `scrollback_offset()` at 0). The mode must end
    /// on that, and it must end LOUDLY, because the user is still looking at a
    /// cue that says their keys are being dropped.
    #[test]
    fn a_child_zeroing_the_offset_ends_scroll_mode_out_loud() {
        let mut app = app_with_scrolled_back_pty();
        assert!(app.scroll_mode_active(), "test setup: in scroll mode");

        // Stand in for the child's escape sequence by landing the grid where
        // those sequences measurably land it. The sequences themselves are
        // exercised end-to-end in
        // `no_child_escape_sequence_silently_resumes_forwarding`.
        app.selected_terminal_surface_client()
            .unwrap()
            .set_scrollback(0);

        app.reconcile_scroll_mode();

        assert!(
            !app.scroll_mode_active(),
            "the mode must not outlive the view it described"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        let message = app.status.message();
        assert!(
            message.contains("Scroll mode ended"),
            "the exit must be announced; got {message:?}"
        );
        assert!(
            message.contains(&app.bindings.labels_for(Action::ScrollPageUp)),
            "the announcement must say how to get back; got {message:?}"
        );
    }

    /// A user snapping to the live edge is not a surprise, so that exit stays
    /// quiet. Without this the status line would nag on every ordinary return
    /// from scrollback and the real announcement would stop meaning anything.
    #[test]
    fn a_user_snap_to_the_live_edge_leaves_scroll_mode_quietly() {
        let mut app = app_with_scrolled_back_pty();
        app.reset_pty_scrollback();
        app.reconcile_scroll_mode();
        assert!(!app.scroll_mode_active());
        assert!(
            !app.status.message().contains("Scroll mode ended"),
            "a user-driven return to the live edge must not announce itself; got {:?}",
            app.status.message()
        );
    }

    /// The batch in which the mode dies is still suppressed. The keystroke in it
    /// was aimed at a pane the user believed was frozen, and they cannot have
    /// read the status message that had not been drawn yet.
    #[test]
    fn the_batch_that_ends_scroll_mode_still_drops_its_keystroke() {
        let mut app = app_with_scrolled_back_pty();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.selected_terminal_surface_client()
            .unwrap()
            .set_scrollback(0);

        app.process_raw_input_bytes(b"x");
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "the keystroke that raced the mode's death must not reach the PTY"
        );
        assert!(!app.scroll_mode_active(), "the mode ended in that batch");
        assert!(app.status.message().contains("Scroll mode ended"));

        // The NEXT keystroke is forwarded normally: the user has been told.
        app.process_raw_input_bytes(b"y");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "typing must work again once the mode is over"
        );
    }

    /// End-to-end over the three sequences that were measured to zero the
    /// offset. The child emits its escape while the user is scrolled back, the
    /// reader parses it like any other bytes (there is no branch that holds a
    /// scrolled-back surface's output out of the parser), the offset drops to 0
    /// under the user, and `reconcile_scroll_mode` must end the mode OUT LOUD.
    /// Measured here: all three sequences reach that outcome, well inside the
    /// loop's one-second budget.
    ///
    /// The PREMISE and the INVARIANT are asserted separately, and that split is
    /// the point. The premise is the measured claim in the paragraph above,
    /// that each of these three sequences zeroes the offset; the invariant is
    /// that the mode never ends, and forwarding never resumes, in silence.
    /// Asserting only the invariant inside a timing-tolerant `else` would hide
    /// a sequence that stopped zeroing the offset, since a still-scrolled-back
    /// pane suppresses typing trivially. So the premise is polled and asserted
    /// on its own, and once it holds the reconcile is synchronous, which is why
    /// the invariant below needs no tolerance at all.
    #[test]
    fn no_child_escape_sequence_silently_resumes_forwarding() {
        for (name, escape) in [
            ("alternate screen", "\\033[?1049h"),
            ("erase scrollback", "\\033[3J"),
            ("full reset", "\\033c"),
        ] {
            let mut app = test_app(default_bindings());
            let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
            // Print history, then block on `read` so the escape is emitted only
            // once the test says so, i.e. strictly after the user has scrolled
            // back. `sleep` afterwards keeps the child (and its grid) alive.
            let args = vec![
                "-c".to_string(),
                format!(
                    "printf 'L%s\\n' 1 2 3 4 5 6 7 8 9 10 11 12; read _ignored; \
                     printf '{escape}'; sleep 30"
                ),
            ];
            let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 5, 40, 100)
                .expect("spawn pty");
            app.engine
                .providers
                .insert(TabId::new(slot_tab.clone()), client);
            app.input_target = InputTarget::Agent;
            app.session_surface = SessionSurface::Agent;
            app.fullscreen_overlay = FullscreenOverlay::Agent;
            app.set_focused_pty_size((5, 40));

            enter_scroll_mode(&mut app, 3);

            // Unblock the child's `read` by writing to the PTY directly. This
            // deliberately bypasses the key path, which is suppressed here: the
            // point is that the CHILD acts on its own while the user reads.
            app.selected_terminal_surface_client()
                .unwrap()
                .write_bytes(b"\n")
                .expect("unblock the child");

            // PREMISE. Give the child time to emit the escape and dux's reader
            // thread time to parse it, then assert the offset ITSELF, not the
            // mode. This is the claim the doc above makes and it is measured
            // here rather than assumed: waiting on the offset is waiting on the
            // fact the rest of the test depends on.
            let mut zeroed = false;
            for _ in 0..200 {
                if app
                    .selected_terminal_surface_client()
                    .is_some_and(|p| p.scrollback_offset() == 0)
                {
                    zeroed = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                zeroed,
                "{name}: this sequence no longer pulls the grid to the live \
                 edge, so it no longer hands typing back to the child and the \
                 invariant below would be testing nothing"
            );

            // INVARIANT. With the grid already back at the live edge the
            // reconcile is synchronous, so there is no timing to tolerate: the
            // mode must end, and it must end out loud.
            app.reconcile_scroll_mode();
            assert!(
                !app.scroll_mode_active(),
                "{name}: the mode outlived the view it described, so the cue \
                 now lies about where the keystrokes are going"
            );
            assert!(
                app.status.message().contains("Scroll mode ended"),
                "{name}: the mode ended with nothing said; status was {:?}",
                app.status.message()
            );
            // And typing really is back, which is what made the silence
            // dangerous in the first place.
            app.process_raw_input_bytes(b"z");
            assert!(
                app.engine.pty_input.contains_key(&slot_tab),
                "{name}: the child took the view back, so typing must reach it"
            );
        }
    }

    /// A surface that dies while scrolled back takes its mode with it, in
    /// silence. The loud exit is reserved for a LIVE pane that yanked itself to
    /// the bottom; a torn-down PTY has no keystroke routing left to be
    /// surprised by, and warning about it would also mean warning again if the
    /// agent relaunches under the same id.
    #[test]
    fn a_torn_down_surface_drops_its_scroll_mode_in_silence() {
        let mut app = app_with_scrolled_back_pty();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.remove(TabIdRef::new(&slot_tab));

        app.reconcile_scroll_mode();

        assert!(app.scroll_mode.is_empty(), "the stale mode must not linger");
        assert!(
            !app.status.message().contains("Scroll mode ended"),
            "a dead surface must not announce anything; got {:?}",
            app.status.message()
        );
    }

    /// Scroll mode belongs to the surface the user scrolled, not to the app.
    /// Without the key, scrolling back in one agent would swallow typing in the
    /// next agent the user switched to.
    #[test]
    fn scroll_mode_does_not_follow_the_user_to_another_surface() {
        let mut app = app_with_scrolled_back_pty();
        assert!(app.scroll_mode_active());

        let other = "another-session".to_string();
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 5, 40, 100)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(other.clone()), client);
        app.engine.sessions[0].slot_tab_id = other;

        assert!(
            !app.scroll_mode_active(),
            "a different surface is at its own live edge"
        );
    }

    /// A resize is the OTHER way the view snaps back under the user, and it is
    /// DUX's own doing: the render path resizes the PTY whenever the pane
    /// geometry changes, and growing the viewport pulls the offset down. So
    /// merely widening the dux window while reading scrollback must not produce
    /// a warning accusing "the program in this pane" of something it had not
    /// done. The message must name the effect and offer causes, not assert one.
    #[test]
    fn a_window_resize_ends_scroll_mode_without_blaming_the_program() {
        let mut app = app_with_scrolled_back_pty();
        assert!(app.scroll_mode_active(), "test setup: in scroll mode");

        // Grow the pane from the 5 rows the fixture spawned to 24, exactly as
        // the render path does when the dux window gets taller.
        app.selected_terminal_surface_client()
            .unwrap()
            .resize(24, 40)
            .expect("resize");
        assert_eq!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset(),
            0,
            "test premise: growing the viewport pulls the view to the live edge"
        );

        app.reconcile_scroll_mode();

        assert!(!app.scroll_mode_active(), "the mode must end");
        let msg = app.status.message().clone();
        assert!(
            msg.contains("Scroll mode ended"),
            "the end of the mode must be announced; got {msg:?}"
        );
        assert!(
            msg.contains("resize"),
            "the message must offer the cause that actually applies here, \
             rather than blaming the agent; got {msg:?}"
        );
        assert!(
            !msg.contains("the program in this pane pulled"),
            "the message must not assert a cause it cannot know; got {msg:?}"
        );
    }

    /// The same message promises that keystrokes reach the program again. That
    /// is only true when the input target IS the PTY. In non-interactive mode
    /// the keys are dux's own commands and never reached the child, so the
    /// sentence would be describing something that was not happening.
    #[test]
    fn the_end_of_scroll_mode_only_promises_keystrokes_when_they_go_to_the_pty() {
        let mut interactive = app_with_scrolled_back_pty();
        assert_eq!(interactive.input_target, InputTarget::Agent);
        interactive
            .selected_terminal_surface_client()
            .unwrap()
            .set_scrollback(0);
        interactive.reconcile_scroll_mode();
        let msg = interactive.status.message().clone();
        assert!(
            msg.contains("keystrokes reach it again"),
            "in interactive mode the promise is true and worth making; got {msg:?}"
        );

        let mut non_interactive = app_with_scrolled_back_pty();
        non_interactive.input_target = InputTarget::None;
        non_interactive
            .selected_terminal_surface_client()
            .unwrap()
            .set_scrollback(0);
        non_interactive.reconcile_scroll_mode();
        let msg = non_interactive.status.message().clone();
        assert!(
            msg.contains("Scroll mode ended"),
            "the mode still ends out loud; got {msg:?}"
        );
        assert!(
            !msg.contains("keystrokes"),
            "the keys were dux's own commands, so nothing was being held back \
             from the child; got {msg:?}"
        );
    }

    /// The other direction of the same rule.
    ///
    /// The offset scroll mode mirrors is per-surface, living in each PTY client,
    /// so scroll mode is per-surface too: snapping ANY surface to its live edge
    /// must not clear the mode of an agent parked in scrollback, or it would
    /// keep its frozen view and offset while losing its cue, its status and the
    /// suppression of typed keys. Two surfaces scrolled back at once is an
    /// ordinary state.
    #[test]
    fn snapping_another_surface_to_its_live_edge_leaves_this_ones_scroll_mode_alone() {
        let mut app = app_with_scrolled_back_pty();
        let first = app.engine.sessions[0].slot_tab_id().to_string();
        let parked_at = app
            .selected_terminal_surface_client()
            .unwrap()
            .scrollback_offset();
        assert!(
            parked_at > 0,
            "test setup: the first surface is scrolled back"
        );

        // Move to a second live surface (swapping the slot pointer is this
        // file's established way to move the selection between agents).
        let other = "another-session".to_string();
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 5, 40, 100)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(other.clone()), client);
        app.engine.sessions[0].slot_tab_id = other;

        // Snap THAT surface to its live edge. It is already there; the point is
        // that the action names one surface and must touch only that one.
        app.reset_pty_scrollback();

        // Back to the first surface, exactly where the user left it.
        app.engine.sessions[0].slot_tab_id = first.clone();

        assert_eq!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset(),
            parked_at,
            "the first surface's view never moved"
        );
        assert!(
            app.scroll_mode_active(),
            "a surface still parked above its live edge is still in scroll mode"
        );

        // And the harm the mode exists to prevent must still be prevented.
        app.process_raw_input_bytes(b"x");
        assert!(
            !app.engine.pty_input.contains_key(&first),
            "a keystroke must not reach a pane whose view is frozen"
        );
    }

    /// A key the option handed to the agent is a TYPED key, and while scrolled
    /// back every typed key is suppressed. Tab is no exception: it must not go
    /// back down the Global ladder, where `FocusNext` would move the focus out
    /// from under a frozen view.
    #[test]
    fn scrolled_back_tab_neither_types_nor_moves_focus_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let mut fill = String::new();
        for n in 0..40 {
            let _ = writeln!(fill, "L{n:02}");
        }
        feed_until_history(&mut app, &fill, 18);
        enter_scroll_mode(&mut app, 3);
        assert!(app.scroll_mode_active(), "test setup: scroll mode is on");
        app.engine.pty_input.remove(&session_id);

        for (code, mods) in [
            (KeyCode::Tab, KeyModifiers::NONE),
            (KeyCode::BackTab, KeyModifiers::SHIFT),
            (KeyCode::Tab, KeyModifiers::SHIFT),
        ] {
            tap_center(&mut app, code, mods);
            assert!(
                !app.engine.pty_input.contains_key(&slot_tab),
                "{code:?} while scrolled back must not reach the agent"
            );
            assert_eq!(
                app.focus,
                FocusPane::Center,
                "{code:?} while scrolled back must not move focus either"
            );
        }
    }

    /// While scrolled back, the scroll bindings win and plain typing is
    /// suppressed (the raw path's scroll-mode rule, extended to the minimized
    /// pane). This is the mutation guard on the `!scroll_mode_active()` gate:
    /// delete it and the `x` below lands in the PTY.
    #[test]
    fn scrolled_back_minimized_scroll_keys_win_and_typing_is_suppressed() {
        let mut app = app_with_minimized_typeable_agent();
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let mut fill = String::new();
        for n in 0..40 {
            let _ = writeln!(fill, "L{n:02}");
        }
        feed_until_history(&mut app, &fill, 18);
        enter_scroll_mode(&mut app, 3);
        assert!(app.scroll_mode_active(), "test setup: scroll mode is on");
        app.engine.pty_input.remove(&session_id);

        // Plain typing is suppressed: nothing written, nothing stamped.
        tap_center(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "typing while scrolled back must be suppressed, not forwarded"
        );

        // The line-scroll keys act on the scrollback.
        let before = app
            .selected_terminal_surface_client()
            .expect("provider")
            .scrollback_offset();
        tap_center(&mut app, KeyCode::Up, KeyModifiers::NONE);
        let after = app
            .selected_terminal_surface_client()
            .expect("provider")
            .scrollback_offset();
        assert!(after > before, "Up while scrolled back must keep scrolling");

        // `q` snaps back to the live edge instead of quitting or typing.
        tap_center(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
        assert_eq!(
            app.selected_terminal_surface_client()
                .expect("provider")
                .scrollback_offset(),
            0,
            "q while scrolled back must snap to the live edge"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn scrolled_back_allows_scroll_page_up() {
        let mut app = app_with_scrolled_back_pty();
        let before = app
            .selected_terminal_surface_client()
            .unwrap()
            .scrollback_offset();

        let result = app.process_raw_input_bytes(b"\x1b[5~");
        assert!(!result);
        let after = app
            .selected_terminal_surface_client()
            .unwrap()
            .scrollback_offset();
        assert!(
            after >= before,
            "PgUp should increase or maintain scrollback offset"
        );
    }

    #[test]
    fn scrolled_back_allows_scroll_to_bottom() {
        let mut app = app_with_scrolled_back_pty();
        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0
        );

        let result = app.process_raw_input_bytes(b"q");
        assert!(!result);
        assert_eq!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset(),
            0,
            "'q' should scroll to bottom when scrolled back"
        );
    }

    #[test]
    fn scrolled_back_allows_scroll_to_top_via_home() {
        let mut app = app_with_scrolled_back_pty();
        // Ensure we're scrolled back.
        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0
        );

        app.selected_terminal_surface_client()
            .unwrap()
            .set_scrollback(2);
        let before = app
            .selected_terminal_surface_client()
            .unwrap()
            .scrollback_offset();

        let result = app.process_raw_input_bytes(b"\x1b[H");
        assert!(!result);
        let after = app
            .selected_terminal_surface_client()
            .unwrap()
            .scrollback_offset();
        assert!(
            after >= before,
            "Home should scroll to top of buffer, got offset {after} (was {before})"
        );
    }

    #[test]
    fn scrolled_back_allows_scroll_to_bottom_via_end() {
        let mut app = app_with_scrolled_back_pty();
        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0
        );

        let result = app.process_raw_input_bytes(b"\x1b[F");
        assert!(!result);
        assert_eq!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset(),
            0,
            "End should scroll to bottom when scrolled back"
        );
    }

    // ── Click-outside-fullscreen tests ──────────────────────────────

    /// A dock terminal holding the keyboard, so a scroll of the dock is a scroll
    /// of a part a selection in the agent above it does not live in.
    fn attach_dock_terminal(app: &mut App) -> String {
        let dock_id = "dock-terminal".to_string();
        app.engine.companion_terminals.insert(
            dock_id.clone(),
            dux_core::model::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Standalone,
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn(
                    "sh",
                    &["-c".to_string(), "sleep 5".to_string()],
                    std::path::Path::new("."),
                    24,
                    80,
                    5,
                )
                .expect("spawn dock pty"),
                sort_order: 0,
                created_at: chrono::Utc::now(),
            },
        );
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some(dock_id.clone());
        dock_id
    }
}
