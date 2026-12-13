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

    // -- The fullscreen raw-input path --

    // -- Maximized (fullscreen) surfaces must not answer windowed geometry --
    //
    // These tests deliberately RENDER into a `TestBackend` instead of using
    // `install_mouse_layout`. The synthetic fixture records no tab regions at
    // all and hand-picks divider columns, so it cannot reproduce the bug:
    // the stale rects only exist because a real frame recorded them.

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

    // ── Minimized typing (typeable center pane) ─────────────────────

    // ---------------------------------------------------------------
    // Bracket paste and input batching tests
    // ---------------------------------------------------------------

    // -- Host paste routing (`App::handle_paste`) --

    // ── One search behaviour everywhere ─────────────────────────────────────
    //
    // Type to filter, the movement keys walk the filtered results, the confirm
    // key acts on the highlighted one, the close key leaves search and clears
    // the query in the same press, and a second close key shuts the modal.
    //
    // Every test below drives real keys through `handle_key` rather than
    // poking the prompt, because the bug class these guard is a key falling
    // through the wrong branch.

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
