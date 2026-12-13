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
