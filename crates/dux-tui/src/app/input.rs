#[cfg(test)]
mod tests {

    use dux_core::ids::{TabId, TabIdRef};
    use std::path::PathBuf;

    use crate::app::DraggedDivider;
    use crate::app::MouseTarget;
    use crate::app::components::{ButtonPressedTarget, PressedButton};
    use crate::app::{ConfirmAnswer, ConfirmFocus};
    use crate::numeric::usize_to_u16_wrapping;
    use dux_core::worker::ReviewCopyConsent;
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    use crate::app::test_support::*;
    use crate::app::{
        AgentLaunchKind, App, CenterMode, ChangeAgentProviderMode, ConfigureFieldFocus,
        CreateAgentBranchInspection, CreateAgentRequest, FocusPane, FullscreenOverlay, InputTarget,
        LeftItem, LeftRow, MacroEditFocus, NameNewAgentFocus, OverlayCheckbox, OverlayCheckboxId,
        OverlayMouseLayout, PickProjectWorktreePrompt, ProcessInfo, ProjectChooserIntent,
        ProjectWorktreeEntry, PromptState, RenameSessionFocus, ResourceKind, ResourceStats,
        RightSection, RuntimeTargetId, StartupCommandLogFocus, StartupCommandLogPrompt, TextInput,
        WorkerEvent,
    };
    use crate::app::{StartupLogViewer, pick_project_matches};
    use crate::app::{TermGridPos, TerminalSelection};
    use crate::clipboard::Clipboard;
    use crate::keybindings::{Action, BindingScope};
    use crate::model::{
        AgentSession, CompanionTerminalStatus, PrInfo, PrState, Project, ProjectBranchStatus,
        ProviderKind, SessionStatus, SessionSurface,
    };
    use crate::pty::PtyClient;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use dux_core::engine::InFlightKey;
    use dux_core::worker::ResolvedPullRequest;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use tempfile::tempdir;

    #[test]
    fn scroll_line_down_resolves_space_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineDown),
        );
    }

    // -- A click on a linked cell opens the link --

    /// THE HATCH. Ctrl+click on a linked cell gives the click to a
    /// mouse-tracking app and opens nothing, and the child sees a PLAIN press:
    /// the modifier is how the user reached the app, not something the app
    /// asked about.
    #[test]
    fn windowed_ctrl_click_on_a_linked_cell_forwards_a_plain_press_and_opens_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: 5,
            modifiers: KeyModifiers::CONTROL,
        });

        let rendered = wait_for_forwarded_echo(&app, "[<0;10;5M");
        assert!(
            !rendered.contains("[<16;"),
            "the hatch must not leak its own modifier bit to the child; got {rendered:?}"
        );
        nothing_opened(&rx);
        assert!(app.pending_link_click.is_none());
    }

    /// With no app tracking the mouse the hatch chord has nothing to hand the
    /// click to, so it keeps its plain meaning and opens, exactly as the web's
    /// `linkActivateAction` refuses the open only while tracking is on.
    #[test]
    fn ctrl_click_still_opens_when_no_child_is_tracking_the_mouse() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        let ctrl = |kind| MouseEvent {
            kind,
            column: 30,
            row: 5,
            modifiers: KeyModifiers::CONTROL,
        };
        app.handle_mouse(ctrl(MouseEventKind::Down(MouseButton::Left)));
        app.handle_mouse(ctrl(MouseEventKind::Up(MouseButton::Left)));

        assert_eq!(opened_url(&rx), "https://example.com/pr/1");
    }

    /// The hatch on a scrolled-back pane forwards nothing (the scroll
    /// vocabulary owns the pane), and it must not fall back to focusing the
    /// pane either: two of them in a row would then read as a double click and
    /// maximize the surface, which the fullscreen path never did.
    #[test]
    fn a_hatch_click_while_scrolled_back_does_nothing_at_all() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());
        app.focus = FocusPane::Left;

        let ctrl = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: 5,
            modifiers: KeyModifiers::CONTROL,
        };
        app.handle_mouse(ctrl);
        app.handle_mouse(ctrl);

        assert_eq!(app.center_mouse_forward, None);
        assert_eq!(
            app.focus,
            FocusPane::Left,
            "a refused hatch press does not fall back to focusing the pane"
        );
        assert!(
            app.last_mouse_click.is_none(),
            "and it records no click, so a second one cannot pair with it"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a refused hatch press is not half of a double click"
        );
        nothing_opened(&rx);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "and nothing reaches the child either; got {rendered:?}"
        );
    }

    /// Shift is the selection modifier here and the host terminal's own link
    /// modifier while dux holds the mouse, so dux neither opens nor forwards.
    #[test]
    fn windowed_shift_click_on_a_linked_cell_opens_nothing_and_forwards_nothing() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        let shift = |kind| MouseEvent {
            kind,
            column: 30,
            row: 5,
            modifiers: KeyModifiers::SHIFT,
        };
        app.handle_mouse(shift(MouseEventKind::Down(MouseButton::Left)));
        app.handle_mouse(shift(MouseEventKind::Up(MouseButton::Left)));

        nothing_opened(&rx);
        assert_eq!(app.center_mouse_forward, None);
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a Shift press stays dux's selection story; got {rendered:?}"
        );
    }

    /// Opening a link is not a selection gesture: a highlight the user already
    /// completed is left exactly as it was.
    #[test]
    fn opening_a_link_leaves_a_completed_selection_alone() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        app.terminal_selection = Some(TerminalSelection {
            anchor: TermGridPos { row: 0, col: 0 },
            end: TermGridPos { row: 0, col: 4 },
            dragging: false,
            origin: app.snapshot_selection_origin(),
            part: crate::app::CenterPart::Main,
        });

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");

        assert!(
            app.terminal_selection.is_some(),
            "opening a link must not clear what the user had selected"
        );
    }

    // -- The PR banner is a click target --

    /// With no banner drawn there is no rect, and the row belongs to the pane
    /// exactly as it did before any of this.
    #[test]
    fn without_a_banner_the_row_still_belongs_to_the_center_pane() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let rx = recording_opener(&mut app);
        app.focus = FocusPane::Left;

        click_band(&mut app, 30, 19);

        assert_eq!(app.focus, FocusPane::Center, "the pane took the press");
        nothing_opened(&rx);
    }

    // -- The fullscreen raw-input path --

    // -- Maximized (fullscreen) surfaces must not answer windowed geometry --
    //
    // These tests deliberately RENDER into a `TestBackend` instead of using
    // `install_mouse_layout`. The synthetic fixture records no tab regions at
    // all and hand-picks divider columns, so it cannot reproduce the bug:
    // the stale rects only exist because a real frame recorded them.

    #[test]
    fn tab_completes_and_enter_runs_the_first_loose_match() {
        let mut app = palette_app("agent tab", 3);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::Command { input, .. } => {
                assert_eq!(input.text, "toggle-tab-to-agent");
            }
            other => panic!("expected the palette, got {other:?}"),
        }

        let mut app = palette_app("agent tab", 3);
        let before = app.engine.config.ui.tab_reaches_agent;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
        assert_ne!(
            app.engine.config.ui.tab_reaches_agent, before,
            "Enter on the first loose match must run that command"
        );
    }

    #[test]
    fn clicks_land_on_the_right_command_at_the_top_of_the_list() {
        let (mut app, list, offset) = scrolled_palette("agent tab", 0);
        assert_eq!(offset, 0);
        click_palette_row(&mut app, list, 1);
        assert_eq!(palette_selection(&app), 1);
    }

    #[test]
    fn clicks_land_on_the_right_command_once_the_list_has_scrolled() {
        // Selecting the last command scrolls the first three off the top, so a
        // click has to be read through the renderer's own offset.
        let (mut app, list, offset) = scrolled_palette("agent tab", 4);
        assert_eq!(offset, 3, "the fixture must have scrolled");
        click_palette_row(&mut app, list, 0);
        assert_eq!(
            palette_names(&app, "agent tab")[palette_selection(&app)],
            "toggle-tab-to-agent"
        );
        click_palette_row(&mut app, list, 1);
        assert_eq!(
            palette_names(&app, "agent tab")[palette_selection(&app)],
            "close-tab"
        );
    }

    #[test]
    fn attach_pull_request_confirm_closes_the_modal_and_mints_the_keyed_busy() {
        let mut app = test_app(default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;

        app.execute_command("pull-requests")
            .expect("open the pull requests modal");
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::AttachPullRequestInput { .. }),
            "got {:?}",
            app.prompt
        );

        // An empty confirm is refused in place: error status, modal stays open.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            matches!(app.prompt, PromptState::AttachPullRequestInput { .. }),
            "an empty confirm must keep the modal open"
        );

        // Type a reference and confirm. The dispatch spawns a lookup worker
        // against the fixture repo (no remote, so it fails locally without gh);
        // its event stays in the channel, and every assertion here is on the
        // deterministic pre-drain state.
        for ch in ['#', '1', '2'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(
            matches!(app.prompt, PromptState::None),
            "a non-empty confirm closes the modal"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        assert_eq!(app.engine.pending_pr_attach_ops.len(), 1);
        let op_id = app
            .engine
            .pending_pr_attach_ops
            .keys()
            .next()
            .cloned()
            .expect("one pending op");
        let visible = app.status.most_recent().expect("a visible status");
        assert_eq!(
            visible.key.as_deref(),
            Some(op_id.as_str()),
            "the busy must be keyed by the op so the final can replace it"
        );
    }

    #[test]
    fn detach_pull_request_drops_the_attached_pull_request_and_its_badge() {
        let mut app = test_app(default_bindings());
        // Pull requests are held in memory only while the integration is on.
        app.engine.github_integration_enabled = true;
        // The override row has a foreign key on the session row, so the
        // fixture session must be persisted before the pin can be.
        let session = app.engine.sessions[0].clone();
        app.engine
            .session_store
            .upsert_session(&session)
            .expect("persist session");
        let stored = pinned_stored_pr("session-1");
        app.engine
            .session_store
            .seed_pr_for_tests(&stored, dux_core::storage::SeededPr::Attached);
        attach_in_memory(&mut app, &stored);

        app.execute_command("pull-requests").expect("open");
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE))
            .expect("detach the selected one");
        assert!(
            app.engine
                .agent_prs
                .values()
                .flatten()
                .all(|row| !row.attached),
            "the pin must be gone"
        );
        assert!(
            app.engine.session_store.attached_prs_for_tests().is_empty(),
            "the stored pin row must be gone too"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert!(
            app.status.message().contains("Detached"),
            "got {:?}",
            app.status.message()
        );

        assert!(app.engine.shown_pr("session-1").is_none(), "the badge goes");
    }

    /// A second confirm while the first check is out starts no second check:
    /// it says so, and the one answer opens one dialog.
    #[test]
    fn a_second_confirm_while_a_browser_check_is_out_is_refused() {
        let mut app = test_app(default_bindings());
        let outside = tempdir().expect("outside tempdir");
        app.prompt = browser_typing(&app, outside.path());

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.browser_add.next, 1, "one check was started");
        crate::app::test_support::finish_ui_jobs(&mut app);
        assert!(matches!(app.prompt, PromptState::ConfirmInitRepo { .. }));
        assert!(
            app.status.text().contains("still checking"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn project_browser_plain_folder_opens_init_repo_prompt() {
        // The flow this feature exists to open: a plain (non-repo) folder gets
        // the adopt-a-folder prompt, not a dead-end failure modal. Confirming
        // marks the shared in-flight gate; cancelling restores the browser.
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let outside = tempdir().expect("outside tempdir");
        let typed = outside.path().join("plain");
        std::fs::create_dir_all(&typed).expect("typed dir");
        std::fs::create_dir_all(typed.join("node_modules")).expect("candidate dir");
        let browser = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root,
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.to_string_lossy().to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        app.prompt = browser.clone();

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        // The folder is probed on a worker: the browser is still up, with a
        // busy, when the key returns.
        assert!(matches!(app.prompt, PromptState::BrowseProjects { .. }));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        crate::app::test_support::finish_ui_jobs(&mut app);

        let canonical = typed
            .canonicalize()
            .expect("canonical")
            .to_string_lossy()
            .to_string();
        match &app.prompt {
            PromptState::ConfirmInitRepo {
                path, candidates, ..
            } => {
                assert_eq!(path, &canonical);
                assert_eq!(candidates, &vec!["node_modules".to_string()]);
            }
            other => panic!("expected the init-repo prompt, got {other:?}"),
        }

        // Cancel restores the browser at the same location with the typed path
        // intact, not rebuilt at the start directory.
        app.resolve_confirm_init_repo(ConfirmAnswer::Cancel);
        match &app.prompt {
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                ..
            } => {
                assert!(*editing_path, "cancel must keep the path editor open");
                assert_eq!(
                    path_input.text,
                    typed.to_string_lossy(),
                    "cancel must keep the typed path"
                );
            }
            other => panic!("cancel must restore the browser, got {other:?}"),
        }

        // Re-open and confirm: the shared in-flight gate is marked.
        app.prompt = PromptState::ConfirmInitRepo {
            path: canonical.clone(),
            name: String::new(),
            candidates: vec!["node_modules".to_string()],
            focus: ConfirmFocus::Confirm,
            return_prompt: Box::new(PromptState::None),
        };
        app.resolve_confirm_init_repo(ConfirmAnswer::Confirm);
        assert!(
            !app.engine
                .mark_in_flight(dux_core::engine::InFlightKey::InitialCommit(canonical)),
            "confirm must mark InFlightKey::InitialCommit"
        );
    }

    #[test]
    fn project_browser_exit_path_editor_binding_returns_to_browse_mode() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root,
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text("/tmp/demo".to_string()),
            tab_completions: vec!["/tmp/demo/".to_string()],
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                tab_completions,
                ..
            } => {
                assert!(!*editing_path);
                assert!(path_input.is_empty());
                assert_eq!(tab_completions, &Vec::<String>::new());
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
    }

    #[test]
    fn new_tab_picker_esc_creates_no_tab() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();

        app.open_new_tab_provider_prompt()
            .expect("open new-agent-tab picker");
        assert!(matches!(app.prompt, PromptState::ChangeAgentProvider(_)));

        let should_quit = app
            .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("handle esc");
        assert!(!should_quit);

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine
                .session_store
                .count_agent_tabs(&session_id)
                .expect("count tabs"),
            0
        );
    }

    /// Minimizing an agent leaves focus on the pane you were in.
    ///
    /// Jumping to the sidebar made the Center-scope tab keys dead the instant
    /// you minimized, with nothing on screen explaining why.
    #[test]
    fn exit_interactive_from_a_multi_tab_agent_keeps_focus_on_the_agent_pane() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.process_raw_input_bytes(&[0x07]);

        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.session_surface, SessionSurface::Agent);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "minimizing must not move focus off the pane the user was in"
        );
    }

    /// A SINGLE-tab agent stays on the Center pane too. The old single-tab
    /// return-to-Projects rationale (nothing to switch between, so the pane
    /// bought nothing) is obsolete: the minimized pane is now TYPEABLE, so
    /// leaving focus on it is what keeps keystrokes reaching the agent,
    /// whatever the tab count and however the strip is configured to render.
    #[test]
    fn exit_interactive_from_a_single_tab_agent_keeps_focus_on_the_center_pane() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.always_show_tab_strip = true;
        let session_id = app.engine.sessions[0].id.clone();
        assert_eq!(
            app.session_tab_ids(&session_id).len(),
            1,
            "the fixture must be a single-tab agent or this proves nothing"
        );
        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.process_raw_input_bytes(&[0x07]);

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "minimizing must land on the typeable center pane regardless of tab count"
        );
    }

    /// A custom exit key migrated off the retired `exit_interactive` still
    /// minimizes the fullscreen pane, and (bound to a chord) it re-enters
    /// fullscreen from the minimized center pane through the same activation.
    /// The custom key must be a CHORD to reach the bindings from the typeable
    /// pane: a typing-owned key like Home now belongs to the agent there.
    #[test]
    fn a_migrated_custom_exit_key_reopens_a_minimized_agent() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["ctrl-e"])]);
        let mut app = test_app(bindings);
        app.interactive_patterns = app.bindings.interactive_byte_patterns();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.insert(
            TabId::new(slot_tab.clone()),
            PtyClient::spawn(
                "sh",
                &["-c".to_string(), "printf ready; sleep 0.2".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );

        app.focus = FocusPane::Center;
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        // Ctrl-e is 0x05 on the wire; the raw path must honor the custom key.
        app.process_raw_input_bytes(&[0x05]);

        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "minimizing lands on the typeable center pane"
        );

        // The two-way toggle re-enters from the pane focus landed on.
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert_eq!(app.focus, FocusPane::Center);
    }

    /// Enter from the sidebar on a LIVE agent focuses the windowed TYPEABLE
    /// center pane: no fullscreen, no raw-input target, snapped
    /// to the live edge, typeable through the derived predicate.
    #[test]
    fn enter_from_left_on_a_live_agent_focuses_the_windowed_typeable_pane() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.insert(
            TabId::new(slot_tab.clone()),
            PtyClient::spawn(
                "sh",
                &["-c".to_string(), "printf ready; sleep 30".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );
        app.focus = FocusPane::Left;
        // Park the pane in scroll mode so the snap to the live edge is
        // observable (Enter must land at the live edge, not in history).
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "Enter focuses the windowed pane, never fullscreen (decision 9)"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert!(
            app.center_typeable(),
            "the pane must type into the agent after Enter"
        );
        assert!(
            !app.scroll_mode_active(),
            "Enter must snap the pane to the live edge"
        );
    }

    /// The fullscreen toggle from the sidebar KEEPS reopening fullscreen for
    /// a live agent: only the explicit activate action lands windowed.
    #[test]
    fn ctrl_g_from_left_on_a_live_agent_opens_fullscreen() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.providers.insert(
            TabId::new(slot_tab.clone()),
            PtyClient::spawn(
                "sh",
                &["-c".to_string(), "printf ready; sleep 30".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );
        app.focus = FocusPane::Left;

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn session_switch_closes_terminal_overlay_but_keeps_pty() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        app.fullscreen_overlay = FullscreenOverlay::Terminal;

        // Switch to project row (index 0): simulates user clicking a different item.
        app.set_left_selection(0);

        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.engine.companion_terminals.len(), 1);
    }

    /// The agents pane reaches the same folder browser the palette command
    /// does. The `<n> new agent` flow has no way into a standalone agent, so
    /// the key sits beside it rather than hiding behind the palette.
    ///
    /// With ZERO projects, deliberately: `new_agent` refuses there ("no
    /// projects yet"), and a folder agent needs no project at all, so it must
    /// not inherit that refusal. This is the state a brand new install is in,
    /// and it is exactly when someone reaches for a folder they already have.
    #[test]
    fn the_agents_pane_standalone_key_opens_the_folder_browser_with_no_projects() {
        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app(default_bindings());
            app.engine.sessions.clear();
            app.engine.projects.clear();
            app.focus = FocusPane::Left;

            app.handle_key(key).expect("the key must be handled");

            assert_in_the_standalone_name_step(&app, &format!("{key:?}"));
        }
    }

    /// The filter row is a live query over the pane, and the browser covers the
    /// pane it filters: leaving it engaged means coming back to a pruned list
    /// nobody asked for, carrying a query the user has by then forgotten
    /// typing. The chord reaches dux there (the filter's text input rejects
    /// modifier chords), so the action has to close the filter on its way out.
    #[test]
    fn the_standalone_key_closes_the_agent_filter_behind_it() {
        for section in ["agent row", "terminal row"] {
            let mut app = test_app(default_bindings());
            app.focus = FocusPane::Left;
            if section == "terminal row" {
                add_terminal(
                    &mut app,
                    "term-1",
                    dux_core::model::TerminalOwner::Standalone,
                );
                app.reselect_left_terminal("term-1");
            }
            app.open_agent_filter();
            app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
                .expect("the letter types into the query");
            assert!(app.agent_filter.is_some(), "{section}: fixture");

            app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
                .expect("the chord must be handled");

            assert!(
                app.agent_filter.is_none(),
                "{section}: the filter must not survive behind the browser"
            );
            assert_in_the_standalone_name_step(&app, section);
        }
    }

    /// A standalone agent needs nothing selected, so it is creatable from any
    /// row of the pane, a terminal's included.
    #[test]
    fn a_terminal_row_starts_a_standalone_agent_too() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-1");

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
            .expect("the key must be handled");

        assert_in_the_standalone_name_step(&app, "terminal row");
    }

    /// Picking a plain folder that is not a repository is accepted: the
    /// add-project validator would have refused it, and this flow must not
    /// consult it. Nothing is initialized in the folder either, and the pick
    /// itself creates nothing at all: it asks for a name first.
    #[test]
    fn picking_a_plain_folder_for_a_standalone_agent_is_accepted() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        let before: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();

        pick_standalone_folder(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert_ne!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "a plain folder is the ordinary case: {}",
            app.status.text()
        );
        let after: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(
            before, after,
            "picking a folder must not initialize anything in it"
        );
    }

    /// A typed path is the same choice as a navigated one: in a browser opened
    /// to run a standalone agent it asks for the agent's name, and never adds
    /// the folder as a project (whose validator would refuse a plain folder
    /// anyway, which is the ordinary case here).
    #[test]
    fn typing_a_path_for_a_standalone_agent_asks_for_a_name() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        app.open_standalone_agent_browser();
        type_path_and_confirm(&mut app, folder.path());

        match &app.prompt {
            PromptState::NameStandaloneAgent { folder: picked, .. } => {
                assert_eq!(
                    *picked,
                    crate::app::StandaloneFolder::Picked(
                        folder.path().to_string_lossy().to_string()
                    )
                );
            }
            other => panic!("expected the standalone name prompt, got {other:?}"),
        }
    }

    /// The sibling half: a typed path in a browser opened to ADD A PROJECT
    /// still goes to the add-project flow, which offers to initialize a plain
    /// folder rather than running an agent in it.
    #[test]
    fn typing_a_path_for_a_project_still_adds_a_project() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        app.open_project_browser();
        type_path_and_confirm(&mut app, folder.path());

        assert!(
            matches!(app.prompt, PromptState::ConfirmInitRepo { .. }),
            "expected the add-project flow's adopt-a-folder prompt, got {:?}",
            app.prompt
        );
    }

    /// Picking the folder does not create anything: it asks for a name, the
    /// same single field the web dialog shows once a folder is chosen.
    #[test]
    fn picking_a_folder_for_a_standalone_agent_asks_for_a_name_first() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        pick_standalone_folder(&mut app, folder.path());

        match &app.prompt {
            PromptState::NameStandaloneAgent { folder: picked, .. } => {
                assert_eq!(
                    *picked,
                    crate::app::StandaloneFolder::Picked(
                        folder.path().to_string_lossy().to_string()
                    )
                );
            }
            other => panic!("expected the name prompt, got {other:?}"),
        }
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "picking the folder must not have created anything yet"
        );
    }

    // The sidebar search over terminals is proved by a JOURNEY test rather than a
    // matcher call: see
    // `render::tests::the_sidebar_filter_hides_terminals_that_do_not_match_the_query`,
    // which opens the filter, types a query, and reads the surviving rows out of
    // the frame buffer, so it fails when the matcher is right but the list is
    // not filtered.

    /// Choosing an older run swaps the preview. The read is off-thread, so the
    /// selection moves immediately and the content follows.
    #[test]
    fn moving_the_picker_selection_previews_the_older_run() {
        let mut app = test_app(default_bindings());
        seed_two_startup_runs(&app);
        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });

        tap(&mut app, KeyCode::Down);
        assert_eq!(
            startup_logs_prompt(&app).selected,
            1,
            "the selection moves without waiting on the disk"
        );
        drain_until(&mut app, "older startup log preview", |app| {
            startup_logs_prompt(app).content == "old log"
        });
        assert_eq!(startup_logs_prompt(&app).content, "old log");
    }

    /// A drag in the fullscreen startup log that is scrolled down highlights
    /// and copies the lines under the pointer, not the log's first lines.
    #[test]
    fn startup_log_fullscreen_drag_while_scrolled_copies_the_drawn_lines() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        fn record(text: &str) -> anyhow::Result<()> {
            let mut copied = COPIED
                .lock()
                .map_err(|_| anyhow::anyhow!("the test's clipboard lock is poisoned"))?;
            *copied = text.to_string();
            Ok(())
        }

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: "project \"demo\"".to_string(),
            path: None,
            display_name: "startup.log".to_string(),
            content: (0..40)
                .map(|index| format!("line {index:02}"))
                .collect::<Vec<_>>()
                .join("\n"),
            scroll_offset: 10,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let body = app.mouse_layout.focused_term.expect("log body");

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            body.x,
            body.y,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        // Highlighted on screen, not only copied: the drag covers line 10 to
        // line 12, so those drawn rows wear the selection background and the
        // rows below them do not.
        let highlighted = render_at(&mut app, 120, 24);
        for row in 0..usize::from(body.height) {
            let line = 10 + row;
            let y = body.y + u16::try_from(row).expect("a drawn row fits");
            assert_eq!(
                highlighted[(body.x, y)].bg == app.theme.selection_bg,
                (10..=12).contains(&line),
                "row {y} draws line {line}, highlighted only inside the drag"
            );
        }
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        drain_until(
            &mut app,
            "startup command log clipboard copy status",
            |app| app.status.text() == "Startup command log text copied to clipboard.",
        );

        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "line 10\nline 11\nline 12",
            "the copy is the lines drawn under the drag"
        );
    }

    /// Drag over the first three rows drawn in `body`, checking that exactly
    /// those rows are highlighted, then release, which copies them.
    fn drag_over_the_first_three_drawn_rows(app: &mut App, body: Rect) {
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            body.x,
            body.y,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        let highlighted = render_at(app, 120, 40);
        for row in 0..body.height {
            assert_eq!(
                highlighted[(body.x, body.y + row)].bg == app.theme.selection_bg,
                row <= 2,
                "drawn row {row} is highlighted only inside the drag"
            );
        }
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            body.x + body.width.saturating_sub(1),
            body.y + 2,
        ));
        drain_until(app, "startup command log clipboard copy status", |app| {
            app.status.text() == "Startup command log text copied to clipboard."
        });
    }

    /// In the fullscreen startup log scrolled past its 65,535th row, a drag
    /// highlights and copies the lines drawn under it.
    #[test]
    fn a_drag_in_the_fullscreen_log_past_the_u16_rows_selects_the_drawn_lines() {
        static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        fn record(text: &str) -> anyhow::Result<()> {
            let mut copied = COPIED
                .lock()
                .map_err(|_| anyhow::anyhow!("the test's clipboard lock is poisoned"))?;
            *copied = text.to_string();
            Ok(())
        }

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: "project \"demo\"".to_string(),
            path: None,
            display_name: "startup.log".to_string(),
            content: long_startup_log("log line"),
            scroll_offset: PAST_THE_U16_ROWS.1,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        render_at(&mut app, 120, 40);
        let body = app.mouse_layout.focused_term.expect("log body");

        drag_over_the_first_three_drawn_rows(&mut app, body);

        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "log line 69000\nlog line 69001\nlog line 69002",
            "the copy is the lines drawn under the drag"
        );
    }

    /// The same drag in the startup-log dialog's output body.
    #[test]
    fn a_drag_in_the_log_dialog_past_the_u16_rows_selects_the_drawn_lines() {
        static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        fn record(text: &str) -> anyhow::Result<()> {
            let mut copied = COPIED
                .lock()
                .map_err(|_| anyhow::anyhow!("the test's clipboard lock is poisoned"))?;
            *copied = text.to_string();
            Ok(())
        }

        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(record);
        app.prompt = PromptState::StartupCommandLogs(StartupCommandLogPrompt {
            return_to: None,
            scope_label: "project \"demo\"".to_string(),
            entries: Vec::new(),
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            content: long_startup_log("output line"),
            scroll_offset: PAST_THE_U16_ROWS.1,
            wrap_width: 0,
            wrapped: Vec::new(),
            focus: StartupCommandLogFocus::List,
        });
        render_at(&mut app, 120, 40);
        let OverlayMouseLayout::StartupCommandLogs { body, .. } = app.overlay_layout.active else {
            panic!("expected the startup command logs layout");
        };

        drag_over_the_first_three_drawn_rows(&mut app, body);

        assert_eq!(
            COPIED.lock().expect("the test's clipboard lock").as_str(),
            "output line 69000\noutput line 69001\noutput line 69002",
            "the copy is the lines drawn under the drag"
        );
    }

    /// Paging down the fullscreen startup log a page at a time reaches the last
    /// line of a log longer than 65,535 wrapped rows.
    #[test]
    fn paging_the_fullscreen_log_past_the_u16_rows_reaches_its_last_line() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(crate::app::StartupLogViewer {
            scope_label: "project \"demo\"".to_string(),
            path: None,
            display_name: "startup.log".to_string(),
            content: long_startup_log("log line"),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        render_at(&mut app, 120, 40);

        // Paging until the view stops moving: the loop ends on its own either way.
        for _ in 0..=PAST_THE_U16_ROWS.0 {
            let before = app
                .startup_log_viewer
                .as_ref()
                .expect("viewer")
                .scroll_offset;
            app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE))
                .expect("the page key");
            if app
                .startup_log_viewer
                .as_ref()
                .expect("viewer")
                .scroll_offset
                == before
            {
                break;
            }
        }

        let drawn = render_at(&mut app, 120, 40);
        let shown = (0..drawn.area.height)
            .map(|y| {
                (0..drawn.area.width)
                    .map(|x| drawn[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            shown.contains(&format!("log line {}", PAST_THE_U16_ROWS.0 - 1)),
            "paging must reach the log's last line: {shown}"
        );
    }

    #[test]
    fn toggle_always_show_tabs_flips_and_persists() {
        let mut app = test_app(default_bindings());
        assert!(!app.engine.config.ui.always_show_tab_strip);

        app.execute_command("toggle-always-show-tabs").unwrap();
        assert!(app.engine.config.ui.always_show_tab_strip);

        app.execute_command("toggle-always-show-tabs").unwrap();
        assert!(!app.engine.config.ui.always_show_tab_strip);
    }

    #[test]
    fn toggle_tab_to_agent_flips_and_persists() {
        let mut app = test_app(default_bindings());
        assert!(!app.engine.config.ui.tab_reaches_agent);

        app.execute_command("toggle-tab-to-agent").unwrap();
        assert!(app.engine.config.ui.tab_reaches_agent);

        app.execute_command("toggle-tab-to-agent").unwrap();
        assert!(!app.engine.config.ui.tab_reaches_agent);
    }

    // ── Minimized typing (typeable center pane) ─────────────────────

    /// Ctrl-g from the Left pane reopens fullscreen for a live selected agent
    /// and never launches a dormant one.
    #[test]
    fn ctrl_g_from_left_reopens_fullscreen_for_a_live_agent() {
        let mut app = app_with_minimized_typeable_agent();
        app.focus = FocusPane::Left;

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .expect("handle key");

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert_eq!(app.focus, FocusPane::Center);
    }

    /// An App with a live PTY in fullscreen interactive agent mode and a mouse
    /// layout, for the click-outside-overlay tests.
    fn app_with_interactive_agent_pty() -> App {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        let client = PtyClient::spawn("sh", &args, std::path::Path::new("."), 5, 40, 100)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);

        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.set_focused_pty_size((5, 40));
        install_mouse_layout(&mut app);
        app
    }

    #[test]
    fn click_outside_fullscreen_agent_exits_interactive_mode() {
        let mut app = app_with_interactive_agent_pty();
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);

        // Click at (1,1) which is inside the left pane, outside focused_term
        // (focused_term starts at x=21). SGR coords are 1-based.
        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clicking outside overlay must exit interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "clicking outside overlay must dismiss fullscreen"
        );
    }

    #[test]
    fn click_inside_fullscreen_agent_stays_in_interactive_mode() {
        let mut app = app_with_interactive_agent_pty();
        assert_eq!(app.input_target, InputTarget::Agent);

        // Click at (30, 5) which is inside focused_term (x=21..76, y=1..17).
        // SGR coords are 1-based so (31, 6).
        let bytes = sgr_mouse_down(31, 6);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "clicking inside overlay must stay in interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::Agent,
            "clicking inside overlay must keep fullscreen"
        );
    }

    #[test]
    fn click_outside_fullscreen_terminal_exits_interactive_mode() {
        let mut app = app_with_interactive_agent_pty();
        // Switch to terminal interactive mode.
        app.input_target = InputTarget::Terminal;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        app.session_surface = SessionSurface::Terminal;

        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clicking outside overlay must exit terminal interactive mode"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "clicking outside overlay must dismiss terminal fullscreen"
        );
    }

    #[test]
    fn click_outside_fullscreen_terminal_keeps_focus_on_the_center_pane() {
        let mut app = app_with_interactive_agent_pty();
        app.input_target = InputTarget::Terminal;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        app.session_surface = SessionSurface::Terminal;
        app.focus = FocusPane::Center;

        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "closing the overlay keeps focus on the terminal that was typed into"
        );
    }

    #[test]
    fn scrolled_back_allows_click_outside_exit() {
        // Use the scrolled-back helper (which prints enough lines to create
        // history) and install a mouse layout so click-outside detection works.
        let mut app = app_with_scrolled_back_pty();
        install_mouse_layout(&mut app);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "test setup: should be scrolled back"
        );

        let bytes = sgr_mouse_down(2, 2);
        let result = app.process_raw_input_bytes(&bytes);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clicking outside overlay must exit interactive mode even when scrolled back"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "clicking outside overlay must dismiss fullscreen even when scrolled back"
        );
    }

    #[test]
    fn ctrl_d_on_a_terminal_row_shows_the_close_confirm() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-1");

        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        app.handle_key(ctrl_d).unwrap();

        assert!(
            matches!(
                &app.prompt,
                PromptState::ConfirmDeleteTerminal { terminal_id, .. } if terminal_id == "term-1"
            ),
            "Ctrl+d on a terminal row asks before closing that terminal, got {:?}",
            app.prompt
        );
    }

    // ---------------------------------------------------------------
    // Bracket paste and input batching tests
    // ---------------------------------------------------------------

    /// Drive the macro editor the way a user does: open a new macro, type the
    /// name, move focus to the body, engage it, type, leave edit mode, confirm.
    fn add_macro_through_the_editor(app: &mut App, name: &str, text: &str) {
        app.handle_key(key(KeyCode::Char('n')))
            .expect("open new macro editor");
        type_chars(app, name);
        app.handle_key(key(KeyCode::Tab))
            .expect("move focus to the body");
        let engage = app
            .bindings
            .first_key_reaching(Action::EngageCommitInput, |_| true)
            .expect("an engage binding");
        app.handle_key(press(engage)).expect("engage the body");
        type_chars(app, text);
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        // The confirm key ENGAGES the unengaged body rather than saving from it,
        // so the save has to come from the Save button.
        for _ in 0..MACRO_FOCUS_ORDER.len() {
            if macro_focus(app) == MacroEditFocus::Save {
                break;
            }
            app.handle_key(key(KeyCode::Tab)).expect("focus forward");
        }
        app.handle_key(key(KeyCode::Enter)).expect("save");
    }

    #[test]
    fn macro_add_two_both_survive_flush_to_disk() {
        // The config snapshot passed to save_eager is built from the CURRENT
        // in-memory macros (not a pre-edit clone), so adding A then B must
        // result in BOTH A and B on disk after a flush.
        let mut app = test_app(default_bindings());
        let config_path = app.engine.paths.config_path.clone();
        app.open_edit_macros();

        // Add macro A --------------------------------------------------
        add_macro_through_the_editor(&mut app, "alpha", "Hello A");
        assert!(
            app.engine.config.macros.entries.contains_key("alpha"),
            "macro A must be in config after save"
        );

        // Add macro B --------------------------------------------------
        add_macro_through_the_editor(&mut app, "bravo", "Hello B");
        assert!(
            app.engine.config.macros.entries.contains_key("bravo"),
            "macro B must be in config after save"
        );

        // Flush and check both macros are on disk ----------------------
        app.engine.config_writer.flush();
        let disk = std::fs::read_to_string(&config_path).expect("read config after flush");
        assert!(
            disk.contains("alpha"),
            "macro A (alpha) must appear on disk after flush, got:\n{disk}"
        );
        assert!(
            disk.contains("bravo"),
            "macro B (bravo) must appear on disk after flush, got:\n{disk}"
        );
    }

    // -- Host paste routing (`App::handle_paste`) --

    #[test]
    fn a_horizontal_arrow_moves_the_caret_rather_than_the_focus() {
        // The selection-toggle action's default keys include the horizontal
        // arrows, and this modal has a focus concept for them to move. The
        // field must still win while it has focus, or typing a reference would
        // silently jump focus onto a button.
        let mut app = test_app(default_bindings());
        reference_first_modal(&mut app, "abc");
        app.handle_key(key(KeyCode::Left)).expect("left");
        match &app.prompt {
            PromptState::PullRequestInput { input, focus, .. } => {
                assert_eq!(input.cursor, 2, "the caret moved");
                assert_eq!(*focus, crate::app::PullRequestInputFocus::Input);
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
    }

    // ── One search behaviour everywhere ─────────────────────────────────────
    //
    // Type to filter, the movement keys walk the filtered results, the confirm
    // key acts on the highlighted one, the close key leaves search and clears
    // the query in the same press, and a second close key shuts the modal.
    //
    // Every test below drives real keys through `handle_key` rather than
    // poking the prompt, because the bug class these guard is a key falling
    // through the wrong branch.

    fn browse_state(app: &App) -> (bool, String, usize, usize) {
        let PromptState::BrowseProjects {
            entries,
            filter,
            searching,
            selected,
            ..
        } = &app.prompt
        else {
            panic!("expected the project browser, got {:?}", app.prompt);
        };
        let needle = filter.text.to_lowercase();
        let visible = entries
            .iter()
            .filter(|entry| needle.is_empty() || entry.label.to_lowercase().contains(&needle))
            .count();
        (*searching, filter.text.clone(), *selected, visible)
    }

    #[test]
    fn browse_projects_search_moves_and_escapes_in_one_press() {
        let mut app = browse_projects_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let (searching, filter, _, visible) = browse_state(&app);
        assert!(searching && filter == "beta");
        assert_eq!(visible, 2);

        tap(&mut app, KeyCode::Down);
        let (_, _, selected, _) = browse_state(&app);
        assert_eq!(selected, 1, "Down must move through the filtered results");

        tap(&mut app, KeyCode::Esc);
        let (searching, filter, _, visible) = browse_state(&app);
        assert!(!searching && filter.is_empty());
        assert_eq!(visible, 3);

        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn browse_projects_confirm_opens_the_highlighted_entry_while_searching() {
        let mut app = browse_projects_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        tap(&mut app, KeyCode::Down);
        let PromptState::BrowseProjects { entries, .. } = &app.prompt else {
            panic!("expected the browser");
        };
        let target = entries[2].path.clone();
        tap(&mut app, KeyCode::Enter);
        let PromptState::BrowseProjects { current_dir, .. } = &app.prompt else {
            panic!("expected the browser to stay open on a directory");
        };
        assert_eq!(
            *current_dir, target,
            "the confirm key must open the highlighted entry, not merely end search"
        );
    }

    /// While the browser's search row is up, its footer names what each key
    /// really does there: the open key opens the highlighted entry (it does not
    /// merely end the search) and the close key clears the search. Each named
    /// key is then pressed, rebound, and does what the footer said.
    #[test]
    fn browse_projects_search_footer_names_what_its_keys_do() {
        let ctrl_alt = |n: u8| {
            crokey::KeyCombination::new(KeyCode::F(n), KeyModifiers::CONTROL | KeyModifiers::ALT)
        };
        let bindings = || {
            crate::keybindings::RuntimeBindings::new(|action| match action {
                Action::OpenEntry => vec![ctrl_alt(6)],
                Action::CloseOverlay => vec![ctrl_alt(7)],
                Action::Confirm => vec![ctrl_alt(8)],
                _ => crate::keybindings::BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec()),
            })
        };
        let press = |app: &mut App, n: u8| {
            app.handle_key(KeyEvent::new(
                KeyCode::F(n),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ))
            .expect("handle key");
        };
        let screen = |app: &mut App| {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 50))
                .expect("terminal");
            terminal.draw(|frame| app.render(frame)).expect("render");
            let buf = terminal.backend().buffer().clone();
            buf.content()
                .iter()
                .map(|cell| cell.symbol().to_string())
                .collect::<Vec<_>>()
                .chunks(160)
                .map(<[std::string::String]>::concat)
                .collect::<Vec<_>>()
                .join("\n")
        };

        let mut app = browse_projects_app();
        app.bindings = bindings();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let shown = screen(&mut app);
        let open = app.bindings.label_for(Action::OpenEntry);
        let close = app.bindings.label_for(Action::CloseOverlay);
        let confirm = app.bindings.label_for(Action::Confirm);
        assert!(shown.contains(&format!("<{open}> open")), "{shown}");
        assert!(shown.contains(&format!("<{close}> clear")), "{shown}");
        assert!(
            !shown.contains(&format!("<{confirm}>")),
            "the confirm key does nothing in the browser's search row:\n{shown}"
        );

        // The close key clears the search and leaves the browser open.
        press(&mut app, 7);
        let (searching, filter, _, _) = browse_state(&app);
        assert!(!searching && filter.is_empty());

        // The open key opens the highlighted entry.
        let mut app = browse_projects_app();
        app.bindings = bindings();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let PromptState::BrowseProjects { entries, .. } = &app.prompt else {
            panic!("expected the browser");
        };
        let target = entries[1].path.clone();
        press(&mut app, 6);
        let PromptState::BrowseProjects { current_dir, .. } = &app.prompt else {
            panic!("expected the browser to stay open on a directory");
        };
        assert_eq!(*current_dir, target);
    }

    // ══════════════════════════════════════════════════════════════════════
    // `ClearTextField` is a binding, not a hardcoded chord: the hint bars name
    // it through `Action::ClearTextField` and the key handlers resolve it
    // through the bindings.
    // ══════════════════════════════════════════════════════════════════════

    #[test]
    fn clearing_a_full_text_field_follows_its_binding() {
        let bindings = bindings_with_overrides(&[(Action::ClearTextField, &["ctrl-u"])]);
        let mut app = test_app(bindings);
        app.prompt = PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "project-1".to_string(),
            project_name: "demo".to_string(),
            input: TextInput::with_text("npm install".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .expect("handle rebound clear");
        let PromptState::ConfigureStartupCommand { ref input, .. } = app.prompt else {
            panic!("prompt changed");
        };
        assert!(
            input.text.is_empty(),
            "the rebound clear key must empty the field, got {:?}",
            input.text
        );
    }

    // ══════════════════════════════════════════════════════════════════════
    // The resource monitor's footer is built from
    // `label_for(Action::CloseOverlay)`, so its handler resolves the close key
    // through the binding rather than matching a literal `KeyCode::Esc`.
    // ══════════════════════════════════════════════════════════════════════

    // ══════════════════════════════════════════════════════════════════════
    // `PromptState::StartupCommandLogs` is reachable: the read-logs journey
    // opens the picker, and the picker promotes to the fullscreen viewer.
    // ══════════════════════════════════════════════════════════════════════
}
