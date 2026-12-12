use super::changes_tree::diff_max_scroll;
use super::components::wrap_lines::cluster_width;
use super::components::{ButtonPressedTarget, FocusStep, PressedButton, next_focus};
use super::keys::is_reverse_tab;
use super::kill_running::killed_runtime_message;
use super::modal::{
    ModalKeyStep, binding_lookup_is_suppressed, click_target, focus_move_step, modal_key_step,
};
use super::mouse_events::{DOUBLE_CLICK_THRESHOLD, MOUSE_WHEEL_LINES, wheel_lines};
use super::overlay_dismiss;
use super::pty_ownership::{PtyDriver, PtyWrite};
use super::row_card::changes_agent_row;
use super::selection::snapshot_cell_columns;
use super::settings::provider_picker_kind;
use super::standalone_chooser::PickerHalf;
use super::startup_log::STARTUP_LOG_ROW_HEIGHT;
use super::terminal_links::{
    LinkPressDecision, TerminalPressAction, decide_terminal_press, sgr_button_code,
};
use super::text_input::TextInput;
use super::{
    App, BrowsePurpose, CenterMode, ClickCount, CloneProjectFocus, CompletionAnswer,
    ConfigReloadFailedFocus, ConfigureFieldFocus, ConfirmAnswer, ConfirmFocus,
    ConfirmNonDefaultBranchFocus, DeleteAgentFocus, DeleteWorktreeFocus, DemotedInputPatterns,
    DraggedDivider, FieldEngagement, FirstLoadButton, FocusPane, FolderOp, FullscreenOverlay,
    InputTarget, KeyClaim, KillRunningFooterAction, LaunchView, MacroBarState, MacroEditFocus,
    MacroEditState, MouseClickTarget, NameNewAgentFocus, NameStandaloneAgentFocus, NormalizedPaste,
    OnDormant, OverlayCheckbox, OverlayCheckboxId, OverlayMouseLayout, PendingLinkClick,
    PendingMacroDelete, ProjectChooserIntent, PromptState, RawBatchEnd, RawInputDispatch,
    RawInputFlow, RawInputPlan, RawScroll, RawSeqAction, RecreateWorkingCopyFocus,
    RenameSessionFocus, RightSection, StandaloneFolder, StartupCommandLogFocus,
    exit_search_clearing_filter, pick_project_matches,
};
use crate::config::MacroSurface;
use crate::git;
use crate::keybindings::{Action, BindingScope, text_field_owns_key};
use crate::model::{ChangedFile, SessionSurface};
use crate::numeric::u32_to_u16_wrapping;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use dux_core::engine::WaitedSave;
use dux_core::ids::{SessionIdRef, TabId, TabIdRef};
use dux_core::project_browser::AddPathProbe;
use dux_core::pty::ScrollDirection;
use dux_core::statusline::StatusTone;
use dux_core::worker::{
    BranchWarningKind, BrowserEntry, CreateAgentRequest, NonDefaultBranchAction,
};
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) const ESC_AMBIGUITY_TIMEOUT: Duration = Duration::from_millis(25);

/// The full-text field of whichever `Configure*` modal is open, read-only.
pub(super) fn configure_project_text_input(prompt: &PromptState) -> Option<&TextInput> {
    match prompt {
        PromptState::ConfigureStartupCommand { input, .. }
        | PromptState::ConfigureProjectEnv { input, .. }
        | PromptState::ConfigureGlobalEnv { input, .. } => Some(input),
        _ => None,
    }
}

/// Which control has focus in whichever `Configure*` modal is open.
pub(super) fn configure_focus(prompt: &PromptState) -> Option<ConfigureFieldFocus> {
    match prompt {
        PromptState::ConfigureStartupCommand { focus, .. }
        | PromptState::ConfigureProjectEnv { focus, .. }
        | PromptState::ConfigureGlobalEnv { focus, .. } => Some(*focus),
        _ => None,
    }
}

/// Point focus at a configure modal's control; focusing anything but the field
/// leaves edit mode, so a focused button never sits behind a swallowing field.
fn set_configure_focus(prompt: &mut PromptState, next: ConfigureFieldFocus) {
    match prompt {
        PromptState::ConfigureStartupCommand { focus, .. }
        | PromptState::ConfigureProjectEnv { focus, .. }
        | PromptState::ConfigureGlobalEnv { focus, .. } => *focus = next,
        _ => {}
    }
}

pub(super) fn configure_project_text_input_mut(prompt: &mut PromptState) -> Option<&mut TextInput> {
    match prompt {
        PromptState::ConfigureStartupCommand { input, .. }
        | PromptState::ConfigureProjectEnv { input, .. }
        | PromptState::ConfigureGlobalEnv { input, .. } => Some(input),
        _ => None,
    }
}

/// Flip the randomized-name box; ticking fills `input` with a fresh pet name and
/// unticking clears it only if the user has not typed over it.
pub(super) fn flip_randomized_name(
    input: &mut TextInput,
    ticked: &mut bool,
    generated: &mut Option<String>,
) {
    *ticked = !*ticked;
    if *ticked {
        let name = crate::git::docker_style_name();
        input.set_text(name.clone());
        *generated = Some(name);
        return;
    }
    if generated.as_deref() == Some(input.text.as_str()) {
        input.clear();
    }
    *generated = None;
}

/// What one raw sequence is to the fullscreen key reader.
pub(super) enum RawKeyDecode {
    /// Matched and forwarded by its bytes: a classic-shaped sequence, or any
    /// sequence while extended keys are off.
    Classic,
    /// An extended key, read by meaning.
    Key(KeyEvent),
    /// Shaped like an extended key but not one dux can read: dropped.
    Undecodable,
}

/// Read whatever the terminal has ready straight from its descriptor: a
/// user-space buffer would hold bytes the raw-input loop's poll cannot see.
pub(super) fn read_raw_chunk(
    fd: impl std::os::fd::AsFd,
    buf: &mut [u8],
) -> rustix::io::Result<usize> {
    #[cfg(test)]
    if let Some(err) = READ_FAILS_WITH.get() {
        return Err(err);
    }
    crate::io_retry::retry_on_interrupt_errno(|| rustix::io::read(&fd, &mut *buf))
}

/// Whether a read failing with `err` says the terminal is gone for good: the
/// device hung up or vanished, or the descriptor no longer names it.
pub(super) fn terminal_is_gone(err: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    matches!(err, Errno::IO | Errno::NXIO | Errno::NODEV | Errno::BADF)
}

/// What a wait for the terminal ended on; neither when it timed out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Waited {
    pub(super) input: bool,
    pub(super) woken: bool,
    /// The wait cannot watch the terminal, so `input` says nothing.
    pub(super) unwatchable: bool,
}

/// Wait up to `timeout` for `fd` to be readable or `wake` to fire; a zero timeout
/// only looks, and an interrupting signal does not restart the timeout.
pub(super) fn wait_for_input_or_wake(
    fd: std::os::fd::BorrowedFd<'_>,
    wake: Option<std::os::fd::BorrowedFd<'_>>,
    timeout: Duration,
) -> rustix::io::Result<Waited> {
    use crate::terminal_input::{Readiness, wait_readable};

    let started = Instant::now();
    loop {
        let left = timeout.saturating_sub(started.elapsed());
        let left = rustix::time::Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let waited = match wake {
            Some(wake) => wait_readable([fd, wake], &left),
            None => wait_readable([fd], &left).map(|[input]| [input, Readiness::Waiting]),
        };
        match waited {
            Ok([input, woken]) => {
                return Ok(Waited {
                    input: input == Readiness::Ready,
                    woken: woken != Readiness::Waiting,
                    unwatchable: input == Readiness::Unwatchable,
                });
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MouseTarget {
    LeftPane,
    LeftRow(usize),
    Center,
    FilesPane,
    UnstagedFile(Option<usize>),
    StagedFile(Option<usize>),
    CommitChrome,
    CommitText,
    /// The changes list's search row: a click puts the caret in the field.
    FilesSearch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PromptMouseTarget {
    CommandInput,
    CommandItem(usize),
    BrowseProjectInput,
    PickProjectInput,
    StartupCommandLogsInput,
    BrowseProjectItem(usize),
    /// The search field of the standalone picker's project chooser.
    StandaloneChooserInput,
    /// A row of the standalone picker's project chooser, by its place in the
    /// drawn list.
    StandaloneChooserItem(usize),
    PickEditorItem(usize),
    PickProjectWorktreeItem(usize),
    ManageWorktreeItem(usize),
    ConfirmDeleteWorktreeCancel,
    ConfirmDeleteWorktreeConfirm,
    LeftoverFolderActionItem(usize),
    ConfirmDeleteLeftoverFolderCancel,
    ConfirmDeleteLeftoverFolderConfirm,
    PickProjectItem(usize),
    ProjectActionItem(usize),
    ChangeBaseBranchInput,
    ChangeBaseBranchItem(usize),
    ConfirmChangeBaseBranchCancel,
    ConfirmChangeBaseBranchConfirm,
    ProjectInfoClose,
    ChangeThemeItem(usize),
    ChangeAgentProviderItem(usize),
    ChangeDefaultProviderItem(usize),
    ChangeProjectDefaultProviderItem(usize),
    SetTailscaleModeItem(usize),
    /// A row of the Pull requests modal, by its place in the drawn list.
    PullRequestItem(usize),
    RuntimeKillInput,
    RuntimeKillItem(usize),
    RuntimeKillCancel,
    RuntimeKillHovered,
    RuntimeKillSelected,
    RuntimeKillVisible,
    ConfirmKillCancel,
    ConfirmKillConfirm,
    ConfirmDeleteCancel,
    ConfirmDeleteConfirm,
    ConfirmDeleteTerminalCancel,
    ConfirmDeleteTerminalConfirm,
    ConfirmCloseTabCancel,
    ConfirmCloseTabConfirm,
    ConfirmStopTabCancel,
    ConfirmStopTabConfirm,
    ConfirmDetachAgentCancel,
    ConfirmDetachAgentConfirm,
    ConfirmRecreateWorkingCopyCancel,
    ConfirmRecreateWorkingCopyConfirm,
    ConfirmCheckoutDefaultBranchCancel,
    ConfirmCheckoutDefaultBranchConfirm,
    ConfirmDeleteProjectCancel,
    ConfirmDeleteProjectConfirm,
    ConfirmRemoveProjectCancel,
    ConfirmRemoveProjectConfirm,
    ConfirmDeleteMacroCancel,
    ConfirmDeleteMacroConfirm,
    ConfirmQuitCancel,
    ConfirmQuitConfirm,
    ConfirmDiscardCancel,
    ConfirmDiscardConfirm,
    ConfirmCreateInitialCommitCancel,
    ConfirmCreateInitialCommitConfirm,
    ConfirmInitRepoCancel,
    ConfirmInitRepoConfirm,
    ConfirmNonDefaultBranchCancel,
    ConfirmNonDefaultBranchAdd,
    ConfirmUseExistingBranchCancel,
    ConfirmUseExistingBranchUse,
    ConfigReloadFailedClose,
    ConfigReloadFailedApply,
    AddProjectFailedOk,
    AgentInfoClose,
    FirstLoadPrimary,
    FirstLoadSecondary,
    /// The welcome screen's footer address: a link, so pressing it opens the
    /// site rather than leaving the screen.
    FirstLoadLink,
    StartupCommandLogItem(usize),
    StartupCommandLogsClose,
    StartupCommandInput,
    Checkbox(OverlayCheckboxId),
    RenameInput,
    NameNewAgentInput,
    CloneAddressInput,
    CloneDestinationInput,
    CloneAgentNameInput,
    PullRequestInput,
    PullRequestChooseProject,
    CloneChooseExisting,
    AttachPullRequestInput,
    NameStandaloneAgentInput,
    NameStandaloneAgentUseExisting,
    MacroNameInput,
    MacroTextInput,
    /// Index into `MacroSurface`'s `Agent, Terminal, Both` order.
    MacroSurfaceOption(usize),
    MacroListItem(usize),
    MacroCancel,
    MacroSave,
    ConfigureFieldCancel,
    ConfigureFieldSave,
}

impl ButtonPressedTarget {
    /// Map a hit-tested prompt target to its button-press identifier; `None` for
    /// non-button targets (text inputs, list rows, checkboxes), which arm on Down.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per prompt mouse target, naming the button it presses"
    )]
    fn from_prompt_target(target: PromptMouseTarget) -> Option<Self> {
        match target {
            PromptMouseTarget::PullRequestChooseProject => {
                Some(ButtonPressedTarget::PullRequestChooseProject)
            }
            PromptMouseTarget::NameStandaloneAgentUseExisting => {
                Some(ButtonPressedTarget::StandaloneUseExistingFolder)
            }
            PromptMouseTarget::CloneChooseExisting => {
                Some(ButtonPressedTarget::CloneChooseExisting)
            }
            PromptMouseTarget::RuntimeKillCancel => Some(ButtonPressedTarget::RuntimeKillCancel),
            PromptMouseTarget::RuntimeKillHovered => Some(ButtonPressedTarget::RuntimeKillHovered),
            PromptMouseTarget::RuntimeKillSelected => {
                Some(ButtonPressedTarget::RuntimeKillSelected)
            }
            PromptMouseTarget::RuntimeKillVisible => Some(ButtonPressedTarget::RuntimeKillVisible),
            PromptMouseTarget::ConfirmKillCancel => Some(ButtonPressedTarget::ConfirmKillCancel),
            PromptMouseTarget::ConfirmKillConfirm => Some(ButtonPressedTarget::ConfirmKillConfirm),
            PromptMouseTarget::ConfirmDeleteCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteCancel)
            }
            PromptMouseTarget::ConfirmDeleteConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteConfirm)
            }
            PromptMouseTarget::ConfirmDeleteWorktreeCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteWorktreeCancel)
            }
            PromptMouseTarget::ConfirmDeleteWorktreeConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteWorktreeConfirm)
            }
            PromptMouseTarget::ConfirmDeleteLeftoverFolderCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteLeftoverFolderCancel)
            }
            PromptMouseTarget::ConfirmDeleteLeftoverFolderConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteLeftoverFolderConfirm)
            }
            PromptMouseTarget::ConfirmDeleteTerminalCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteTerminalCancel)
            }
            PromptMouseTarget::ConfirmDeleteTerminalConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteTerminalConfirm)
            }
            PromptMouseTarget::ConfirmCloseTabCancel => {
                Some(ButtonPressedTarget::ConfirmCloseTabCancel)
            }
            PromptMouseTarget::ConfirmCloseTabConfirm => {
                Some(ButtonPressedTarget::ConfirmCloseTabConfirm)
            }
            PromptMouseTarget::ConfirmStopTabCancel => {
                Some(ButtonPressedTarget::ConfirmStopTabCancel)
            }
            PromptMouseTarget::ConfirmStopTabConfirm => {
                Some(ButtonPressedTarget::ConfirmStopTabConfirm)
            }
            PromptMouseTarget::ConfirmDetachAgentCancel => {
                Some(ButtonPressedTarget::ConfirmDetachAgentCancel)
            }
            PromptMouseTarget::ConfirmDetachAgentConfirm => {
                Some(ButtonPressedTarget::ConfirmDetachAgentConfirm)
            }
            PromptMouseTarget::ConfirmRecreateWorkingCopyCancel => {
                Some(ButtonPressedTarget::ConfirmRecreateWorkingCopyCancel)
            }
            PromptMouseTarget::ConfirmRecreateWorkingCopyConfirm => {
                Some(ButtonPressedTarget::ConfirmRecreateWorkingCopyConfirm)
            }
            PromptMouseTarget::ConfirmCheckoutDefaultBranchCancel => {
                Some(ButtonPressedTarget::ConfirmCheckoutDefaultBranchCancel)
            }
            PromptMouseTarget::ConfirmCheckoutDefaultBranchConfirm => {
                Some(ButtonPressedTarget::ConfirmCheckoutDefaultBranchConfirm)
            }
            PromptMouseTarget::ConfirmDeleteProjectCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteProjectCancel)
            }
            PromptMouseTarget::ConfirmDeleteProjectConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteProjectConfirm)
            }
            PromptMouseTarget::ConfirmRemoveProjectCancel => {
                Some(ButtonPressedTarget::ConfirmRemoveProjectCancel)
            }
            PromptMouseTarget::ConfirmRemoveProjectConfirm => {
                Some(ButtonPressedTarget::ConfirmRemoveProjectConfirm)
            }
            PromptMouseTarget::ConfirmDeleteMacroCancel => {
                Some(ButtonPressedTarget::ConfirmDeleteMacroCancel)
            }
            PromptMouseTarget::ConfirmDeleteMacroConfirm => {
                Some(ButtonPressedTarget::ConfirmDeleteMacroConfirm)
            }
            PromptMouseTarget::MacroCancel => Some(ButtonPressedTarget::EditMacroCancel),
            PromptMouseTarget::MacroSave => Some(ButtonPressedTarget::EditMacroSave),
            PromptMouseTarget::ConfigureFieldCancel => {
                Some(ButtonPressedTarget::ConfigureFieldCancel)
            }
            PromptMouseTarget::ConfigureFieldSave => Some(ButtonPressedTarget::ConfigureFieldSave),
            PromptMouseTarget::ConfirmQuitCancel => Some(ButtonPressedTarget::ConfirmQuitCancel),
            PromptMouseTarget::ConfirmQuitConfirm => Some(ButtonPressedTarget::ConfirmQuitConfirm),
            PromptMouseTarget::ConfirmDiscardCancel => {
                Some(ButtonPressedTarget::ConfirmDiscardCancel)
            }
            PromptMouseTarget::ConfirmDiscardConfirm => {
                Some(ButtonPressedTarget::ConfirmDiscardConfirm)
            }
            PromptMouseTarget::ConfirmCreateInitialCommitCancel => {
                Some(ButtonPressedTarget::ConfirmCreateInitialCommitCancel)
            }
            PromptMouseTarget::ConfirmCreateInitialCommitConfirm => {
                Some(ButtonPressedTarget::ConfirmCreateInitialCommitConfirm)
            }
            PromptMouseTarget::ConfirmInitRepoCancel => {
                Some(ButtonPressedTarget::ConfirmInitRepoCancel)
            }
            PromptMouseTarget::ConfirmInitRepoConfirm => {
                Some(ButtonPressedTarget::ConfirmInitRepoConfirm)
            }
            PromptMouseTarget::ConfirmNonDefaultBranchCancel => {
                Some(ButtonPressedTarget::ConfirmNonDefaultBranchCancel)
            }
            PromptMouseTarget::ConfirmNonDefaultBranchAdd => {
                Some(ButtonPressedTarget::ConfirmNonDefaultBranchAdd)
            }
            PromptMouseTarget::ConfirmUseExistingBranchCancel => {
                Some(ButtonPressedTarget::ConfirmUseExistingBranchCancel)
            }
            PromptMouseTarget::ConfirmUseExistingBranchUse => {
                Some(ButtonPressedTarget::ConfirmUseExistingBranchUse)
            }
            PromptMouseTarget::ConfigReloadFailedClose => {
                Some(ButtonPressedTarget::ConfigReloadFailedClose)
            }
            PromptMouseTarget::ConfigReloadFailedApply => {
                Some(ButtonPressedTarget::ConfigReloadFailedApply)
            }
            PromptMouseTarget::AddProjectFailedOk => Some(ButtonPressedTarget::AddProjectFailedOk),
            PromptMouseTarget::AgentInfoClose => Some(ButtonPressedTarget::AgentInfoClose),
            PromptMouseTarget::ProjectInfoClose => Some(ButtonPressedTarget::ProjectInfoClose),
            PromptMouseTarget::ConfirmChangeBaseBranchCancel => {
                Some(ButtonPressedTarget::ConfirmChangeBaseBranchCancel)
            }
            PromptMouseTarget::ConfirmChangeBaseBranchConfirm => {
                Some(ButtonPressedTarget::ConfirmChangeBaseBranchConfirm)
            }
            PromptMouseTarget::FirstLoadPrimary => Some(ButtonPressedTarget::FirstLoadPrimary),
            PromptMouseTarget::FirstLoadSecondary => Some(ButtonPressedTarget::FirstLoadSecondary),
            PromptMouseTarget::FirstLoadLink => Some(ButtonPressedTarget::FirstLoadLink),
            PromptMouseTarget::StartupCommandLogsClose => {
                Some(ButtonPressedTarget::StartupCommandLogsClose)
            }
            PromptMouseTarget::CommandInput
            | PromptMouseTarget::CommandItem(_)
            | PromptMouseTarget::BrowseProjectInput
            | PromptMouseTarget::PickProjectInput
            | PromptMouseTarget::StartupCommandLogsInput
            | PromptMouseTarget::BrowseProjectItem(_)
            | PromptMouseTarget::StandaloneChooserInput
            | PromptMouseTarget::StandaloneChooserItem(_)
            | PromptMouseTarget::PickEditorItem(_)
            | PromptMouseTarget::PickProjectWorktreeItem(_)
            | PromptMouseTarget::ManageWorktreeItem(_)
            | PromptMouseTarget::LeftoverFolderActionItem(_)
            | PromptMouseTarget::PickProjectItem(_)
            | PromptMouseTarget::ProjectActionItem(_)
            | PromptMouseTarget::ChangeBaseBranchInput
            | PromptMouseTarget::ChangeBaseBranchItem(_)
            | PromptMouseTarget::StartupCommandLogItem(_)
            | PromptMouseTarget::StartupCommandInput
            | PromptMouseTarget::ChangeThemeItem(_)
            | PromptMouseTarget::ChangeAgentProviderItem(_)
            | PromptMouseTarget::ChangeDefaultProviderItem(_)
            | PromptMouseTarget::ChangeProjectDefaultProviderItem(_)
            | PromptMouseTarget::SetTailscaleModeItem(_)
            | PromptMouseTarget::PullRequestItem(_)
            | PromptMouseTarget::RuntimeKillInput
            | PromptMouseTarget::RuntimeKillItem(_)
            | PromptMouseTarget::Checkbox(_)
            | PromptMouseTarget::RenameInput
            | PromptMouseTarget::NameNewAgentInput
            | PromptMouseTarget::CloneAddressInput
            | PromptMouseTarget::CloneDestinationInput
            | PromptMouseTarget::CloneAgentNameInput
            | PromptMouseTarget::PullRequestInput
            | PromptMouseTarget::AttachPullRequestInput
            | PromptMouseTarget::NameStandaloneAgentInput
            | PromptMouseTarget::MacroNameInput
            | PromptMouseTarget::MacroTextInput
            | PromptMouseTarget::MacroSurfaceOption(_)
            | PromptMouseTarget::MacroListItem(_) => None,
        }
    }
}

pub(super) fn contains_point(rect: Rect, column: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && column >= rect.x
        && column < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

/// What a raw-input batch delivered to the focused PTY. Typing and pointer
/// reports stamp different suppression windows; `dux_core::pty` classifies both.
#[derive(Default)]
pub(super) struct ForwardedInput {
    typing: bool,
    /// The longest suppression window any pointer report asked for. One drain
    /// stamps once, so the longer window must win over a trailing click's shorter one.
    pointer_window: Option<Duration>,
}

impl ForwardedInput {
    /// Fold one batch of bytes that reached the PTY into the accumulator.
    fn note(&mut self, bytes: &[u8]) {
        match dux_core::pty::classify_pty_write(bytes) {
            dux_core::pty::PtyWriteKind::Typing => self.typing = true,
            dux_core::pty::PtyWriteKind::Pointer(report) => {
                if let Some(window) = dux_core::engine::pointer_suppression_window(report) {
                    self.pointer_window =
                        Some(self.pointer_window.map_or(window, |prev| prev.max(window)));
                }
            }
            dux_core::pty::PtyWriteKind::Ignored => {}
        }
    }

    pub(super) fn any(&self) -> bool {
        self.typing || self.pointer_window.is_some()
    }
}

impl RawInputDispatch {
    pub(super) fn queue(&mut self, bytes: &[u8]) {
        self.forward_batch.extend_from_slice(bytes);
    }

    /// `may_write_pty` is the batch's up-front verdict; the write asks again in
    /// its own critical section, so a mid-batch take-over keeps the rest off the child.
    fn flush(&mut self, app: &mut App) {
        if self.forward_batch.is_empty() {
            return;
        }
        self.needs_selection_clear = true;
        let written = if !self.is_scrolled_back && self.may_write_pty {
            app.write_into_focused_pty_as(&self.forward_batch)
        } else {
            PtyWrite::Refused
        };
        if written != PtyWrite::Refused {
            self.forwarded.note(&self.forward_batch);
        }
        // Only a batch that reached the program moves its paste state.
        if written == PtyWrite::Queued
            && let Some(opens) = crate::raw_input::last_paste_marker_opens(&self.forward_batch)
        {
            app.raw_paste.program_in_paste = opens;
        }
        self.forward_batch.clear();
    }

    fn flush_and_stamp(&mut self, app: &mut App) {
        self.flush(app);
        app.stamp_forwarded_input(&mut self.forwarded);
    }

    pub(super) fn finish(&mut self, app: &mut App, paste: NormalizedPaste) {
        self.flush(app);
        if self.needs_selection_clear {
            app.terminal_selection = None;
        }
        if paste == NormalizedPaste::Forwarded
            && !self.is_scrolled_back
            && app.selected_terminal_surface_client().is_some()
        {
            self.forwarded.typing = true;
        }
        app.stamp_forwarded_input(&mut self.forwarded);
    }
}

/// What a scrolled-back pane can do with a scroll key right now.
#[derive(Clone, Copy, Debug)]
struct LocalScroll {
    /// The pane is scrolled back from the live edge.
    has_scrollback: bool,
    /// The pty has a known height to scroll by.
    has_page_height: bool,
}

fn raw_action_can_reach_pty(action: &RawSeqAction, local: LocalScroll) -> bool {
    match action {
        RawSeqAction::Intercept(
            Action::OpenMacroBar
            | Action::ToggleFullscreen
            | Action::OpenPalette
            | Action::FocusAgent
            | Action::ScrollPageUp
            | Action::ScrollPageDown,
            ..,
        )
        | RawSeqAction::Mouse(..) => false,
        RawSeqAction::Intercept(Action::ScrollLineUp | Action::ScrollLineDown, scroll, ..) => {
            !(*scroll == RawScroll::WhenScrolledBack
                && local.has_scrollback
                && local.has_page_height)
        }
        RawSeqAction::Intercept(Action::ScrollToBottom | Action::ScrollToTop, scroll, ..) => {
            !(*scroll == RawScroll::WhenScrolledBack && local.has_scrollback)
        }
        RawSeqAction::Forward(_) | RawSeqAction::ForwardKey(..) | RawSeqAction::Intercept(..) => {
            true
        }
    }
}

/// What a terminal focus report said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusChange {
    /// The host terminal gained focus.
    Gained,
    /// It lost focus.
    Lost,
}

/// Where a mouse press landed relative to the open overlay's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PressPlace {
    /// Outside the frame, which dismisses most overlays.
    Outside,
    /// Inside it.
    Inside,
}

/// Whether the screen shows the windowed layout or one maximized surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneLayout {
    /// The windowed layout, with every pane on screen.
    Windowed,
    /// A fullscreen surface.
    Maximized,
}

/// Whether the child asked for mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MouseReporting {
    /// It did, so it wants wheel events.
    On,
    /// It did not.
    Off,
}

/// Forward a wheel event to the child instead of scrolling dux: `None` follows
/// mouse reporting, `Some` overrides. Page keys have their own rule below.
pub(super) fn should_forward_wheel(forward_scroll: Option<bool>, mouse: MouseReporting) -> bool {
    match forward_scroll {
        Some(v) => v,
        None => mouse == MouseReporting::On,
    }
}

/// Forward a page key to the child: in the alt screen there is no host
/// scrollback to page, so page keys need no mouse mode.
pub(super) fn should_forward_page(
    forward_scroll: Option<bool>,
    screen: dux_core::pty::ScreenBuffer,
) -> bool {
    match forward_scroll {
        Some(v) => v,
        None => screen == dux_core::pty::ScreenBuffer::Alternate,
    }
}

pub(super) fn relative_point(rect: Rect, column: u16, row: u16) -> Option<(u16, u16)> {
    contains_point(rect, column, row)
        .then_some((column.saturating_sub(rect.x), row.saturating_sub(rect.y)))
}

pub(super) fn relative_point_clamped(rect: Rect, column: u16, row: u16) -> (u16, u16) {
    let column = column
        .max(rect.x)
        .min(rect.x.saturating_add(rect.width.saturating_sub(1)));
    let row = row
        .max(rect.y)
        .min(rect.y.saturating_add(rect.height.saturating_sub(1)));
    (column.saturating_sub(rect.x), row.saturating_sub(rect.y))
}

/// [`cursor_from_single_line_position`] for a field drawn scrolled to its caret:
/// the click is mapped through the same offset the field was drawn at.
pub(super) fn cursor_from_single_line_click(
    text: &str,
    cursor: usize,
    text_area: Rect,
    prefix_width: usize,
    column: u16,
) -> usize {
    let skip = super::render::single_line_scroll(text, cursor, prefix_width, text_area.width);
    skip + cursor_from_single_line_position(&text[skip..], text_area, prefix_width, column)
}

/// Map a clicked column to a byte caret offset in a single-line field, walking
/// display columns and grapheme clusters. A click on a wide glyph's second cell
/// resolves before the glyph, whose caret paints the whole cell; past the end yields `text.len()`.
fn cursor_from_single_line_position(
    text: &str,
    text_area: Rect,
    prefix_width: usize,
    column: u16,
) -> usize {
    use unicode_segmentation::UnicodeSegmentation;

    let relative_col = usize::from(column.saturating_sub(text_area.x));
    let mut target_col = relative_col.saturating_sub(prefix_width);
    for (idx, glyph) in text.grapheme_indices(true) {
        let width = cluster_width(glyph).max(1);
        if target_col < width {
            return idx;
        }
        target_col -= width;
    }
    text.len()
}

/// A filterable list overlay's published geometry: its search field, when it
/// has one, its list, how many rows the list holds and how far it is scrolled.
#[derive(Clone, Copy)]
struct SearchableOverlay {
    input: Option<Rect>,
    list: Rect,
    items: usize,
    offset: usize,
}

#[cfg(test)]
thread_local! {
    /// The error every read on this thread fails with instead of reading, for
    /// a test that needs a read to fail the same way on every system.
    pub(super) static READ_FAILS_WITH: std::cell::Cell<Option<rustix::io::Errno>> =
        const { std::cell::Cell::new(None) };

    /// A byte the maximized pane's reader treats as a quit request, for a test
    /// that no key typed into a maximized pane quits dux.
    pub(super) static RAW_BYTE_ASKS_TO_QUIT: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

impl App {
    pub(super) fn route_minimized_center_key(&mut self, key: KeyEvent) -> bool {
        let typing_owns_key = crate::keybindings::center_typing_owns_key(
            &key,
            if self.engine.config.ui.tab_reaches_agent {
                crate::keybindings::TabKey::ReachesAgent
            } else {
                crate::keybindings::TabKey::MovesPanes
            },
            self.extended_keys,
        );
        let card_owns_center = self.takeover_card_owns_center_key();
        let claim = if typing_owns_key {
            KeyClaim::Typing
        } else {
            KeyClaim::Dux
        };
        if card_owns_center && self.handle_takeover_card_key(key, claim) {
            return true;
        }
        if !typing_owns_key {
            return false;
        }
        if self.keys_type_into_program() {
            self.forward_typing_key_to_center(&key);
            return true;
        }
        // Scrolled back, Tab reaching the agent is swallowed rather than
        // moving panes.
        !card_owns_center
            && self.center_typeable()
            && self.engine.config.ui.tab_reaches_agent
            && matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
    }

    fn focus_or_activate_center(&mut self, key: KeyEvent) -> Result<()> {
        if self.center_typeable() {
            if !self.scroll_mode_active() {
                self.forward_typing_key_to_center(&key);
            }
        } else {
            self.activate_center_agent(OnDormant::Launch, LaunchView::Minimized)?;
        }
        Ok(())
    }

    fn toggle_center_fullscreen(&mut self) -> Result<()> {
        if matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            self.activate_center_agent(OnDormant::Launch, LaunchView::Fullscreen)?;
        } else {
            self.close_top_overlay();
        }
        Ok(())
    }

    fn open_center_macro_bar(&mut self) {
        if self.scroll_mode_active() {
            return;
        }
        if self.selected_terminal_surface_client().is_none() {
            let focus_key = self.bindings.label_for(Action::FocusAgent);
            self.set_error(format!(
                "No running agent or terminal in this pane to send macros to. Press {focus_key} to launch the focused tab first."
            ));
            return;
        }
        self.open_macro_bar();
    }

    fn handle_center_tab_action(&mut self, action: Action) -> Result<bool> {
        // A terminal row's tabs are a dock strip of their own.
        if self.dock_has_focus() || self.selected_row_first_tab().is_some() {
            return Ok(self.handle_dock_tab_action(action));
        }
        match action {
            Action::NextTab => self.focus_tab_relative(FocusStep::Forward),
            Action::PrevTab => self.focus_tab_relative(FocusStep::Backward),
            Action::NewTab => self.open_new_tab_provider_prompt()?,
            Action::CloseTab => self.close_focused_tab_prompt(),
            Action::StopTab => self.stop_focused_tab_prompt(),
            Action::MakeTabFirst => self.make_focused_tab_first(),
            Action::MoveTabLeft => self.move_focused_tab(super::reorder::MoveDir::Up),
            Action::MoveTabRight => self.move_focused_tab(super::reorder::MoveDir::Down),
            Action::SelectTab1 => self.focus_tab_index(0),
            Action::SelectTab2 => self.focus_tab_index(1),
            Action::SelectTab3 => self.focus_tab_index(2),
            Action::SelectTab4 => self.focus_tab_index(3),
            Action::SelectTab5 => self.focus_tab_index(4),
            Action::SelectTab6 => self.focus_tab_index(5),
            Action::SelectTab7 => self.focus_tab_index(6),
            Action::SelectTab8 => self.focus_tab_index(7),
            Action::SelectTab9 => self.focus_tab_index(8),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn handle_center_agent_action(&mut self, action: Action, key: KeyEvent) -> Result<()> {
        if changes_agent_row(action) && self.refuse_row_change() {
            return Ok(());
        }
        if self.handle_center_tab_action(action)? {
            return Ok(());
        }
        match action {
            Action::FocusAgent => self.focus_or_activate_center(key)?,
            Action::ToggleFullscreen => self.toggle_center_fullscreen()?,
            Action::OpenMacroBar => self.open_center_macro_bar(),
            Action::ShowTerminal => self.show_or_open_first_terminal(),
            Action::CycleTerminalLayout => self.cycle_terminal_layout(),
            Action::DeleteSession if self.focused_terminal_to_close().is_some() => {
                self.confirm_close_focused_terminal();
            }
            Action::DeleteSession => self.confirm_delete_selected_session(),
            Action::RenameSession => self.open_rename_session(),
            Action::OpenAgentInfo => self.open_agent_info(),
            Action::OpenCurrentPullRequest if self.current_pr_info().is_some() => {
                self.open_current_pr_in_browser();
            }
            Action::NextPullRequest if self.center_takes_typing() => {
                self.forward_typing_key_to_center(&key);
            }
            Action::NextPullRequest => self.step_pull_request(),
            // A stopped agent beside its terminals starts its first tab,
            // whichever part has focus.
            Action::ReconnectAgent if self.selected_agent_stopped_beside_dock() => {
                self.start_stopped_agent();
            }
            Action::ReconnectAgent => {
                self.activate_center_agent(OnDormant::Launch, LaunchView::Minimized)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn scroll_center_page_up(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let page = usize::from(self.last_diff_height.max(1));
            *scroll = scroll.saturating_sub(page);
        } else if self.center_typeable() && self.should_forward_center_page() {
            self.forward_typing_key_to_center(key);
        } else if self.focused_pty_size().0 > 0 {
            self.scroll_pty(ScrollDirection::Up, usize::from(self.focused_pty_size().0));
        }
    }

    fn scroll_center_page_down(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let page = usize::from(self.last_diff_height.max(1));
            let max_scroll = diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
            *scroll = scroll.saturating_add(page).min(max_scroll);
        } else if self.center_typeable() && self.should_forward_center_page() {
            self.forward_typing_key_to_center(key);
        } else if self.focused_pty_size().0 > 0 {
            self.scroll_pty(
                ScrollDirection::Down,
                usize::from(self.focused_pty_size().0),
            );
        }
    }

    fn scroll_center_line_up(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            *scroll = scroll.saturating_sub(1);
        } else if !self.center_scroll_keys_gated() {
            if self.focused_pty_size().0 > 0 {
                self.scroll_pty(ScrollDirection::Up, 1);
            }
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn scroll_center_line_down(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let max_scroll = diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
            *scroll = scroll.saturating_add(1).min(max_scroll);
        } else if !self.center_scroll_keys_gated() {
            if self.focused_pty_size().0 > 0 {
                self.scroll_pty(ScrollDirection::Down, 1);
            }
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn scroll_center_to_bottom(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            *scroll = diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
        } else if !self.center_scroll_keys_gated() {
            self.reset_pty_scrollback();
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn scroll_center_to_top(&mut self, key: &KeyEvent) {
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            *scroll = 0;
        } else if !self.center_scroll_keys_gated() {
            self.set_pty_scrollback_max();
        } else {
            self.forward_typing_key_to_center(key);
        }
    }

    fn handle_center_scroll_action(&mut self, action: Action, key: &KeyEvent) -> bool {
        match action {
            Action::ScrollPageUp => self.scroll_center_page_up(key),
            Action::ScrollPageDown => self.scroll_center_page_down(key),
            Action::ScrollLineUp => self.scroll_center_line_up(key),
            Action::ScrollLineDown => self.scroll_center_line_down(key),
            Action::ScrollToBottom => self.scroll_center_to_bottom(key),
            Action::ScrollToTop => self.scroll_center_to_top(key),
            _ => return false,
        }
        true
    }

    /// True while keys typed at the center pane go to its child: a live,
    /// typeable surface at the live edge with no take-over card over it.
    pub(crate) fn center_takes_typing(&self) -> bool {
        self.center_typeable() && !self.scroll_mode_active() && !self.card_covers_center()
    }

    fn forward_unbound_center_key(&mut self, key: &KeyEvent) {
        if self.center_typeable() && !self.scroll_mode_active() {
            self.forward_typing_key_to_center(key);
        }
    }

    pub(super) fn handle_center_key(&mut self, key: KeyEvent) -> Result<()> {
        let in_diff = matches!(self.center_mode, CenterMode::Diff { .. });
        let Some(action) = self.bindings.lookup(&key, BindingScope::Center) else {
            if !in_diff {
                self.forward_unbound_center_key(&key);
            }
            return Ok(());
        };

        if self.handle_center_scroll_action(action, &key) {
            return Ok(());
        }
        if !in_diff {
            self.handle_center_agent_action(action, key)?;
        }
        Ok(())
    }
    /// True when a typeable center pane is at the live edge, where scroll keys
    /// must reach the PTY. Other center-pane states consume scroll bindings.
    fn center_scroll_keys_gated(&self) -> bool {
        self.center_typeable()
            && !self.scroll_mode_active()
            && self
                .selected_terminal_surface_client()
                .is_none_or(|p| p.scrollback_offset() == 0)
    }

    /// Page-key forwarding for the minimized typeable pane: according to
    /// `forward_scroll`, or the live alt-screen state when it is auto.
    fn should_forward_center_page(&self) -> bool {
        let fs = self.selected_surface_forward_scroll();
        let alt = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::is_alt_screen)
        {
            dux_core::pty::ScreenBuffer::Alternate
        } else {
            dux_core::pty::ScreenBuffer::Primary
        };
        should_forward_page(fs, alt)
    }

    /// Encode a typed key for the focused center PTY, write it, and stamp the typing
    /// window so its echo is not read as work. The stamp resolves under the surface
    /// id here because `input_target` is `None` in this mode.
    pub(super) fn forward_typing_key_to_center(&mut self, key: &KeyEvent) {
        let Some(provider) = self.selected_terminal_surface_client() else {
            return;
        };
        // The child's DECCKM state is read at encode time so an app that
        // flips it mid-session gets the form it currently expects.
        let cursor_keys = crate::key_encode::CursorKeys::of(provider);
        let bytes = if self.extended_keys == crate::keybindings::ExtendedKeys::On {
            crate::key_encode::encode_for_child(key, cursor_keys)
        } else {
            crate::key_encode::key_event_to_pty_bytes(key, cursor_keys)
        };
        let Some(bytes) = bytes else {
            return;
        };
        // Ownership rides with the write: a pty another device is driving takes
        // the keystroke rather than the child.
        if !self.write_into_focused_pty(&bytes) {
            return;
        }
        self.terminal_selection = None;
        if let Some(id) = self.selected_terminal_surface_id() {
            self.engine.note_pty_input(&id);
        }
    }

    /// Say a macro was not sent because another device drives this terminal,
    /// naming it when it gave dux a name, with the key that takes the row back.
    fn warn_macro_not_sent_elsewhere(&mut self, name: &str, device: Option<String>) {
        let device =
            device.unwrap_or_else(|| crate::app::pty_ownership::UNNAMED_DEVICE.to_string());
        self.set_warning(dux_core::status_text![
            "Did not send macro ",
            q(name),
            format!(": {device} is driving this terminal, so keystrokes from here are not reaching it. Press Take over on the card covering it first.")
        ]);
    }

    /// Say a macro was not sent because nobody drives this terminal yet, with
    /// the key that takes the row.
    fn warn_macro_not_sent_free(&mut self, name: &str) {
        self.set_warning(dux_core::status_text![
            "Did not send macro ",
            q(name),
            ": nothing is driving this terminal yet, so keystrokes from here are not \
             reaching it. Press Take over on the card covering it first."
        ]);
    }

    pub(super) fn handle_macro_bar_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc => {
                // The palette and macro bar are the deliberate exception to the
                // filterable-modal Escape ladder: their search cannot be turned off,
                // so one press closes them.
                self.close_macro_bar();
            }
            KeyCode::Enter => {
                let (query, selected) = if let Some(bar) = &self.macro_bar {
                    (bar.input.text.clone(), bar.selected)
                } else {
                    return false;
                };
                let filtered = self.filtered_macros(&query);
                if let Some((name, payload)) = filtered.get(selected).map(|(name, text)| {
                    (
                        name.to_string(),
                        dux_core::macros::macro_payload_bytes(text),
                    )
                }) {
                    // A macro is a write like any other, so it goes through the
                    // ownership gate; a refusal must say what happened, not claim it sent.
                    match self.focused_pty_takeover_card() {
                        Some(crate::app::pty_ownership::PtyTakeoverCard::Elsewhere { device }) => {
                            self.warn_macro_not_sent_elsewhere(&name, device);
                        }
                        // Nobody is driving it, so nothing was taken away, but the
                        // macro still went nowhere; claiming it was sent would be a lie.
                        Some(crate::app::pty_ownership::PtyTakeoverCard::Free) => {
                            self.warn_macro_not_sent_free(&name);
                        }
                        None => match self.write_into_focused_pty_as(&payload) {
                            PtyWrite::Queued => {
                                self.set_info(dux_core::status_text!["Sent macro ", q(&name), "."]);
                            }
                            // The write went nowhere, so claiming it was sent
                            // would be a lie; say which way it failed and what
                            // to do next.
                            PtyWrite::Dropped => self.set_warning(dux_core::status_text![
                                "Did not send macro ",
                                q(&name),
                                ": the terminal's write queue is full, so dux dropped it. Wait \
                                 for the program to read what is queued, then send the macro again."
                            ]),
                            PtyWrite::Refused => {
                                // A take-over can land between the card read
                                // above and this write, and the card's pass-long
                                // answer still says this surface drives the row;
                                // the registry is the live answer. With nothing
                                // serving there is no registry, and `pty_driver`
                                // answers `Free` for every row.
                                let driver = self
                                    .selected_terminal_surface_id()
                                    .filter(|_| self.pty_ownership().is_some())
                                    .map(|pty_id| self.pty_driver(&pty_id));
                                match driver {
                                    Some(PtyDriver::Elsewhere { device }) => {
                                        self.warn_macro_not_sent_elsewhere(&name, device);
                                    }
                                    Some(PtyDriver::Free) => self.warn_macro_not_sent_free(&name),
                                    _ => self.set_warning(dux_core::status_text![
                                        "Did not send macro ",
                                        q(&name),
                                        ": nothing is running in this terminal to receive it. \
                                         Start it, then send the macro again."
                                    ]),
                                }
                            }
                        },
                    }
                }
                self.close_macro_bar();
            }
            KeyCode::Up => {
                if let Some(bar) = &mut self.macro_bar {
                    bar.selected = bar.selected.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                let count = if let Some(bar) = &self.macro_bar {
                    let query = bar.input.text.clone();
                    self.filtered_macros(&query).len()
                } else {
                    0
                };
                if let Some(bar) = &mut self.macro_bar {
                    bar.selected = (bar.selected + 1).min(count.saturating_sub(1));
                }
            }
            KeyCode::Tab => {
                if let Some(bar) = &self.macro_bar {
                    let query = bar.input.text.clone();
                    let selected = bar.selected;
                    let filtered = self.filtered_macros(&query);
                    if let Some(&(name, _)) = filtered.get(selected) {
                        let name = name.to_string();
                        if let Some(bar) = &mut self.macro_bar {
                            bar.input.set_text(name);
                            bar.selected = 0;
                        }
                    }
                }
            }
            _ => {
                if let Some(bar) = &mut self.macro_bar {
                    let changed = bar.input.handle_key(key);
                    if changed {
                        bar.selected = 0;
                    }
                }
            }
        }
        false
    }

    pub(super) fn open_macro_bar(&mut self) {
        if self.filtered_macros("").is_empty() {
            self.set_info("No macros defined for this surface.");
            return;
        }
        let prev = self.input_target;
        self.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: prev,
        });
        self.input_target = InputTarget::None;
        self.terminal_selection = None;
    }

    fn close_macro_bar(&mut self) {
        if let Some(bar) = self.macro_bar.take() {
            self.input_target = bar.previous_input_target;
        }
    }

    /// Read stdin, split it into terminal sequences, and either handle intercepted
    /// bindings or forward to the active PTY, bypassing crossterm's parser so every
    /// key combination reaches the child.
    pub(crate) fn poll_and_forward_raw_input(
        &mut self,
        terminal: std::os::fd::BorrowedFd<'_>,
    ) -> Result<bool> {
        if !self.raw_input_target_available() {
            return Ok(false);
        }

        // Poll for 100ms, capped while the web server is on: this run loop services
        // its requests, so the wait is a browser's latency (see `App::max_poll_ms`).
        let mut buf = [0u8; 4096];
        let poll_ms = 100u64.min(self.max_poll_ms());
        let held = self.terminal_input.take_bytes();
        let first: &[u8] = if held.is_empty() {
            if !self.wait_for_terminal(terminal, Duration::from_millis(poll_ms))? {
                return self.resolve_pending_bare_esc(terminal, &mut buf);
            }
            let n = self.read_terminal(terminal, &mut buf)?;
            if n == 0 {
                return Ok(false);
            }
            &buf[..n]
        } else {
            &held
        };
        // Raw bytes are input like any other: local state (scroll, selection,
        // the macro bar) can move before the child echoes anything.
        self.mark_frame_dirty();

        let Some(start) = self.raw_input_after_loading(first) else {
            return Ok(false);
        };

        if self.process_raw_input_bytes(&first[start..]) {
            return Ok(true);
        }

        if self.drain_ready_raw_input(terminal, &mut buf)? {
            return Ok(true);
        }

        self.resolve_pending_bare_esc(terminal, &mut buf)
    }

    pub(super) fn reset_raw_input_state(&mut self) {
        self.input_target = InputTarget::None;
        self.terminal_selection = None;
        self.end_forwarding_raw_input();
    }

    /// End the forwarding reader, dropping the key start it holds and closing a
    /// paste it was in so the next reader starts clean: handed on, a held start
    /// would turn the next key into another. A key that stopped it hands its read on.
    pub(super) fn end_forwarding_raw_input(&mut self) {
        self.close_paste_for_forwarded_program();
        let held = self.raw_input_parser.pending().to_vec();
        if self.raw_input_parser.in_bracket_paste() {
            self.cut_paste_off(&held);
        } else {
            self.cut_key_start_off(&held);
        }
        self.clear_forwarding_raw_input();
    }

    /// Forget what the forwarding reader holds but whether its program is in a
    /// paste, for a key that stopped the reader and hands the rest on.
    pub(super) fn clear_forwarding_raw_input(&mut self) {
        self.raw_input_read_while_loading = false;
        self.raw_input_buf.clear();
        self.raw_input_parser.clear();
        self.raw_paste = super::RawPaste {
            program_in_paste: self.raw_paste.program_in_paste,
            ..super::RawPaste::default()
        };
    }

    /// Send the paste end marker for a start the forwarding reader queued, through
    /// the typing gate; refused, the program stays in that paste.
    fn close_paste_for_forwarded_program(&mut self) {
        if !std::mem::take(&mut self.raw_paste.program_in_paste) {
            return;
        }
        if let Some(pty_id) = self.forwarding_reader_pty.clone() {
            let _ = self.write_into_pty(&pty_id, crate::raw_input::BRACKET_PASTE_END);
        }
    }

    fn raw_input_target_available(&mut self) -> bool {
        if self.selected_session().is_none() {
            self.reset_raw_input_state();
            return false;
        }
        if self.selected_terminal_surface_client().is_some() {
            return true;
        }

        let label = match self.focused_surface() {
            SessionSurface::Agent => "Agent",
            SessionSurface::Terminal => "Companion terminal",
        };
        self.reset_raw_input_state();
        self.set_error(format!("{label} disconnected."));
        false
    }

    /// Where in `bytes` the program's input starts: `None` while it has printed
    /// nothing, so the loading phase consumes every byte. The first read after output
    /// ends the loaded state, dropping a held key start and the rest of a paste.
    fn raw_input_after_loading(&mut self, bytes: &[u8]) -> Option<usize> {
        if self
            .selected_terminal_surface_client()
            .is_some_and(|provider| !provider.has_output())
        {
            self.raw_input_read_while_loading = true;
            self.scan_loading_phase(bytes);
            return None;
        }
        if !self.raw_input_read_while_loading {
            return Some(0);
        }
        self.end_forwarding_raw_input();
        Some(self.paste_remainder_in(bytes))
    }

    /// Drain immediately available chunks within one frame budget so a large
    /// paste is not interrupted by intermediate renders.
    fn drain_ready_raw_input(
        &mut self,
        terminal: std::os::fd::BorrowedFd<'_>,
        buf: &mut [u8; 4096],
    ) -> Result<bool> {
        let drain_deadline = std::time::Instant::now() + std::time::Duration::from_millis(16);
        loop {
            if std::time::Instant::now() >= drain_deadline {
                break;
            }
            // A key that handed input to another reader left the rest for it.
            if self.terminal_input.has_unread() {
                break;
            }
            // A key that opened a dialog leaves the next read to its reader.
            if self.run_input_reader() != super::RunInputReader::Forwarding {
                break;
            }
            // Look without waiting: stop if no data.
            if !self.wait_for_terminal(terminal, Duration::ZERO)? {
                break;
            }
            let n2 = self.read_terminal(terminal, buf)?;
            if n2 == 0 {
                break;
            }
            // A chunk that lands while the provider still loads gets the loading
            // phase's treatment, as the first chunk did, rather than being read and dropped.
            let Some(start) = self.raw_input_after_loading(&buf[..n2]) else {
                break;
            };
            let should_exit = self.process_raw_input_bytes(&buf[start..n2]);
            if should_exit {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Decide a held lone Escape or Alt-] after the Escape timeout, with
    /// whatever one more read brings. Returns whether the app should exit.
    fn resolve_pending_bare_esc(
        &mut self,
        terminal: std::os::fd::BorrowedFd<'_>,
        buf: &mut [u8; 4096],
    ) -> Result<bool> {
        if self
            .raw_input_parser
            .expire_held_host_reply(std::time::Instant::now())
        {
            self.raw_input_buf.clear();
        }
        if !self.raw_input_parser.pending_resolves_on_timeout() {
            return Ok(false);
        }

        std::thread::sleep(ESC_AMBIGUITY_TIMEOUT);
        let n = if self.wait_for_terminal(terminal, Duration::ZERO)? {
            self.read_terminal(terminal, buf)?
        } else {
            0
        };
        // An empty read decides the held key on its own.
        let Some(start) = self.raw_input_after_loading(&buf[..n]) else {
            return Ok(false);
        };
        Ok(self.process_raw_input_bytes(&buf[start..n]))
    }

    fn parse_raw_input_sequences(&mut self, bytes: &[u8]) -> Vec<crate::raw_input::ParsedSequence> {
        if self.raw_input_buf.as_slice() != self.raw_input_parser.pending() {
            self.raw_input_parser
                .replace_pending(self.raw_input_buf.as_slice());
        }

        let mut sequences = self.raw_input_parser.feed_sequences(bytes);
        if bytes.is_empty() {
            sequences.extend(self.raw_input_parser.resolve_pending_esc());
        }
        self.raw_input_buf = self.raw_input_parser.pending().to_vec();
        self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
        sequences
    }

    fn demoted_input_patterns(&self) -> DemotedInputPatterns {
        if !self.card_covers_center() {
            return DemotedInputPatterns::default();
        }

        let mut takeover = self.bindings.byte_patterns_for(Action::FocusAgent);
        takeover.push(b" ".to_vec());
        DemotedInputPatterns {
            card_covers: true,
            palette: self.bindings.byte_patterns_for(Action::OpenPalette),
            takeover,
        }
    }

    /// What `seq` is when extended keys are read: a `CSI … u` key or a legacy-shaped
    /// key carrying a field a classic xterm never sends, read by meaning; an
    /// undecodable such sequence; or a sequence forwarded by its bytes.
    pub(super) fn decoded_extended_key(&self, seq: &[u8]) -> RawKeyDecode {
        if self.extended_keys == crate::keybindings::ExtendedKeys::Off
            || !(crate::key_decode::is_extended_key_sequence(seq)
                || crate::key_decode::is_extended_legacy_key_sequence(seq))
        {
            return RawKeyDecode::Classic;
        }
        match crate::key_decode::decode_key(seq) {
            Some(key) => RawKeyDecode::Key(crate::key_encode::fold_ctrl_bracket(key)),
            None => RawKeyDecode::Undecodable,
        }
    }

    fn focused_cursor_keys(&self) -> crate::key_encode::CursorKeys {
        self.selected_terminal_surface_client().map_or(
            crate::key_encode::CursorKeys::Normal,
            crate::key_encode::CursorKeys::of,
        )
    }

    /// Classify a decoded `CSI … u` key in fullscreen. A release is dropped; a press
    /// or repeat matches bindings exactly, so Shift-Enter still reaches the child.
    fn classify_decoded_raw_key(
        &self,
        key: KeyEvent,
        seq: &[u8],
        patterns: &DemotedInputPatterns,
    ) -> Option<RawSeqAction> {
        if key.kind == crossterm::event::KeyEventKind::Release {
            return None;
        }
        if patterns.card_covers {
            for action in [Action::OpenPalette, Action::FocusAgent] {
                if self.bindings.binds_exactly(action, &key) {
                    return Some(RawSeqAction::Intercept(
                        action,
                        RawScroll::Never,
                        seq.to_vec(),
                        Some(key),
                    ));
                }
            }
        }
        if let Some(action) = self.bindings.lookup_exact(&key, BindingScope::Interactive) {
            let scroll = if crate::keybindings::scrolls_only_when_scrolled_back(action) {
                RawScroll::WhenScrolledBack
            } else {
                RawScroll::Never
            };
            return Some(RawSeqAction::Intercept(
                action,
                scroll,
                seq.to_vec(),
                Some(key),
            ));
        }
        Some(RawSeqAction::ForwardKey(key, seq.to_vec()))
    }

    /// Queue what the child gets for a key that falls through: the decoded key's
    /// classic bytes, or the host's bytes when nothing was decoded.
    fn queue_for_child(&self, key: Option<&KeyEvent>, raw: &[u8], dispatch: &mut RawInputDispatch) {
        if let Some(bytes) = self.bytes_for_child(key, raw) {
            dispatch.queue(&bytes);
        }
    }

    /// The bytes the child gets for a key that falls through, or `None` when the
    /// classic encoding cannot express it (logged and dropped, not sent as garbage).
    fn bytes_for_child(&self, key: Option<&KeyEvent>, raw: &[u8]) -> Option<Vec<u8>> {
        let Some(key) = key else {
            return Some(raw.to_vec());
        };
        let bytes = crate::key_encode::encode_for_child(key, self.focused_cursor_keys());
        if bytes.is_none() {
            dux_core::logger::debug(&format!(
                "dropped a key the classic encoding cannot express: {key:?}"
            ));
        }
        bytes
    }

    fn classify_raw_input_sequences(
        &mut self,
        sequences: &[crate::raw_input::ParsedSequence],
    ) -> RawInputPlan {
        let patterns = self.demoted_input_patterns();
        let mut plan = RawInputPlan {
            actions: Vec::with_capacity(sequences.len()),
            origins: Vec::with_capacity(sequences.len()),
            normalized_paste_forwarded: false,
        };
        for (index, parsed) in sequences.iter().enumerate() {
            if let Some(action) = self.classify_raw_input_sequence(
                parsed,
                &patterns,
                &mut plan.normalized_paste_forwarded,
            ) {
                plan.actions.push(action);
                plan.origins.push(index);
            }
        }
        plan
    }

    fn classify_raw_input_sequence(
        &mut self,
        parsed: &crate::raw_input::ParsedSequence,
        patterns: &DemotedInputPatterns,
        normalized_paste_forwarded: &mut bool,
    ) -> Option<RawSeqAction> {
        let seq = parsed.bytes.as_slice();
        let intercepts_allowed = !parsed.in_bracket_paste;
        if intercepts_allowed {
            match self.decoded_extended_key(seq) {
                RawKeyDecode::Key(key) => return self.classify_decoded_raw_key(key, seq, patterns),
                // Forwarded, the host's bytes would type escape-code garbage at
                // the child's prompt; no key was read, so none is typed.
                RawKeyDecode::Undecodable => {
                    dux_core::logger::debug(&format!(
                        "dropped an extended key sequence dux cannot read: {:?}",
                        String::from_utf8_lossy(seq)
                    ));
                    return None;
                }
                RawKeyDecode::Classic => {}
            }
        }
        if intercepts_allowed && patterns.palette.iter().any(|pattern| pattern == seq) {
            return Some(RawSeqAction::Intercept(
                Action::OpenPalette,
                RawScroll::Never,
                seq.to_vec(),
                None,
            ));
        }
        if intercepts_allowed && patterns.takeover.iter().any(|pattern| pattern == seq) {
            return Some(RawSeqAction::Intercept(
                Action::FocusAgent,
                RawScroll::Never,
                seq.to_vec(),
                None,
            ));
        }
        if seq == crate::raw_input::BRACKET_PASTE_START {
            self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
            self.raw_paste.normalize = !self
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_bracketed_paste);
            self.raw_paste.newlines = crate::raw_input::PasteNewlines::default();
            return (!self.raw_paste.normalize).then(|| RawSeqAction::Forward(seq.to_vec()));
        }
        if seq == crate::raw_input::BRACKET_PASTE_END {
            self.raw_paste.in_bracket = self.raw_input_parser.in_bracket_paste();
            let action = (!self.raw_paste.normalize).then(|| RawSeqAction::Forward(seq.to_vec()));
            self.raw_paste.normalize = false;
            self.raw_paste.newlines = crate::raw_input::PasteNewlines::default();
            return action;
        }
        if parsed.in_bracket_paste {
            if !self.raw_paste.normalize {
                return Some(RawSeqAction::Forward(seq.to_vec()));
            }
            let bytes = self.raw_paste.newlines.normalize(seq);
            if bytes.is_empty() {
                return None;
            }
            *normalized_paste_forwarded = true;
            return Some(RawSeqAction::Forward(bytes));
        }
        if let Some(gained) = crate::raw_input::parse_focus_event(seq) {
            self.observe_raw_terminal_focus(if gained {
                FocusChange::Gained
            } else {
                FocusChange::Lost
            });
            return None;
        }
        // The rest of the host's report family is dropped for the same reason as the
        // focus report: dux's emulator answers the child, and forwarding would type here.
        if crate::raw_input::is_device_report(seq) {
            return None;
        }
        if let Some(mouse_event) = crate::raw_input::parse_sgr_mouse(seq) {
            return Some(RawSeqAction::Mouse(mouse_event, seq.to_vec()));
        }
        if let Some((action, conditional)) = self.interactive_patterns.match_sequence(seq) {
            let scroll = if conditional {
                RawScroll::WhenScrolledBack
            } else {
                RawScroll::Never
            };
            return Some(RawSeqAction::Intercept(action, scroll, seq.to_vec(), None));
        }
        Some(RawSeqAction::Forward(seq.to_vec()))
    }

    fn observe_raw_terminal_focus(&mut self, change: FocusChange) {
        if change == FocusChange::Gained {
            self.terminal_focus.on_focus_gained(Instant::now());
        } else {
            self.retire_pending_link_click();
            self.terminal_focus.on_focus_lost();
        }
    }

    /// The batch's up-front verdict on what its keys mean; each write asks again in
    /// its own critical section, so a take-over cuts a host paste mid-sequence.
    fn raw_input_batch_may_write(&mut self, actions: &[RawSeqAction]) -> bool {
        let local = LocalScroll {
            has_scrollback: self
                .selected_terminal_surface_client()
                .is_some_and(|provider| provider.scrollback_offset() > 0),
            has_page_height: self.focused_pty_size().0 > 0,
        };
        let batch_can_reach_pty = actions
            .iter()
            .any(|action| raw_action_can_reach_pty(action, local));
        !batch_can_reach_pty || self.may_type_into_focused_pty()
    }

    fn route_raw_page_scroll(
        &mut self,
        direction: ScrollDirection,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        dispatch.flush(self);
        let forward_scroll = self.selected_surface_forward_scroll();
        let alt_screen = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::is_alt_screen)
        {
            dux_core::pty::ScreenBuffer::Alternate
        } else {
            dux_core::pty::ScreenBuffer::Primary
        };
        if should_forward_page(forward_scroll, alt_screen) {
            if let Some(bytes) = self.bytes_for_child(key, raw)
                && self.write_into_focused_pty(&bytes)
            {
                dispatch.forwarded.note(&bytes);
            }
        } else if self.focused_pty_size().0 > 0 {
            self.scroll_pty(direction, usize::from(self.focused_pty_size().0));
        }
    }

    fn route_raw_line_scroll(
        &mut self,
        direction: ScrollDirection,
        scroll: RawScroll,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        let has_scrollback = self
            .selected_terminal_surface_client()
            .is_some_and(|provider| provider.scrollback_offset() > 0);
        if scroll == RawScroll::WhenScrolledBack && has_scrollback && self.focused_pty_size().0 > 0
        {
            dispatch.flush(self);
            self.scroll_pty(direction, 1);
        } else {
            self.queue_for_child(key, raw, dispatch);
        }
    }

    fn route_raw_scroll_to_bottom(
        &mut self,
        scroll: RawScroll,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        let has_scrollback = self
            .selected_terminal_surface_client()
            .is_some_and(|provider| provider.scrollback_offset() > 0);
        if scroll == RawScroll::WhenScrolledBack && has_scrollback {
            dispatch.flush(self);
            self.reset_pty_scrollback();
        } else {
            self.queue_for_child(key, raw, dispatch);
        }
    }

    fn route_raw_scroll_to_top(
        &mut self,
        scroll: RawScroll,
        raw: &[u8],
        key: Option<&KeyEvent>,
        dispatch: &mut RawInputDispatch,
    ) {
        let has_scrollback = self
            .selected_terminal_surface_client()
            .is_some_and(|provider| provider.scrollback_offset() > 0);
        if scroll == RawScroll::WhenScrolledBack && has_scrollback {
            dispatch.flush(self);
            self.set_pty_scrollback_max();
        } else {
            self.queue_for_child(key, raw, dispatch);
        }
    }

    fn handle_raw_mouse(
        &mut self,
        mouse: MouseEvent,
        raw: &[u8],
        dispatch: &mut RawInputDispatch,
    ) -> RawInputFlow {
        // Stamped here too: a click can leave the pane, which moves the target
        // the stamp is resolved from.
        dispatch.flush_and_stamp(self);
        if self.handle_takeover_card_mouse(mouse) || self.handle_dormant_card_mouse(mouse) {
            return RawInputFlow::Continue;
        }

        let is_scroll = matches!(
            mouse.kind,
            MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight
        );
        if is_scroll {
            return self.handle_raw_mouse_wheel(mouse, raw, dispatch);
        }
        self.handle_raw_mouse_gesture(mouse, raw, dispatch)
    }

    fn handle_raw_mouse_wheel(
        &mut self,
        mouse_event: MouseEvent,
        raw: &[u8],
        dispatch: &mut RawInputDispatch,
    ) -> RawInputFlow {
        let forward_scroll = self.selected_surface_forward_scroll();
        let mouse_mode = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };
        if should_forward_wheel(forward_scroll, mouse_mode) {
            self.terminal_selection = None;
            if self.write_into_focused_pty(raw) {
                dispatch.forwarded.note(raw);
            }
        } else if self.handle_mouse(mouse_event) {
            return RawInputFlow::Return(true);
        }
        RawInputFlow::Continue
    }

    fn handle_raw_mouse_gesture(
        &mut self,
        mouse: MouseEvent,
        raw: &[u8],
        dispatch: &mut RawInputDispatch,
    ) -> RawInputFlow {
        if self.handle_pending_link_mouse(mouse) {
            return RawInputFlow::Continue;
        }
        if self.continue_raw_mouse_forward(mouse) {
            return RawInputFlow::Continue;
        }
        if self.raw_mouse_is_outside_overlay(mouse) {
            self.exit_interactive_mode();
            return RawInputFlow::Return(false);
        }

        let child_wants_mouse = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };
        if self.handle_raw_terminal_press(mouse, child_wants_mouse, dispatch) {
            return RawInputFlow::Continue;
        }
        self.route_raw_terminal_pointer(mouse, raw, child_wants_mouse, dispatch);
        RawInputFlow::Continue
    }

    fn continue_raw_mouse_forward(&mut self, mouse: MouseEvent) -> bool {
        if self.center_mouse_forward.is_none() {
            return false;
        }
        match mouse.kind {
            MouseEventKind::Drag(_) => {
                self.continue_center_mouse_forward(mouse);
                true
            }
            MouseEventKind::Up(_) => {
                self.finish_center_mouse_forward(mouse);
                true
            }
            _ => false,
        }
    }

    fn raw_mouse_is_outside_overlay(&self, mouse: MouseEvent) -> bool {
        matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && !self
                .mouse_layout
                .focused_term
                .is_some_and(|rect| contains_point(rect, mouse.column, mouse.row))
    }

    fn handle_raw_terminal_press(
        &mut self,
        mouse: MouseEvent,
        mouse_reporting: MouseReporting,
        dispatch: &RawInputDispatch,
    ) -> bool {
        let link = self
            .link_at_screen_point(mouse.column, mouse.row)
            .map(str::to_string);
        match decide_terminal_press(
            mouse.kind,
            mouse.modifiers,
            link.as_deref(),
            mouse_reporting,
        ) {
            TerminalPressAction::Link(decision) => {
                let suppress = decision.suppress;
                self.note_link_press(decision, mouse);
                suppress
            }
            TerminalPressAction::ForwardPlainClick => {
                if !dispatch.is_scrolled_back {
                    let button_code = sgr_button_code(MouseButton::Left);
                    self.center_mouse_forward = Some(button_code);
                    self.write_center_mouse_report(button_code, b'M', mouse.column, mouse.row);
                }
                true
            }
            TerminalPressAction::Unclaimed => false,
        }
    }

    fn route_raw_terminal_pointer(
        &mut self,
        mouse: MouseEvent,
        raw: &[u8],
        mouse_reporting: MouseReporting,
        dispatch: &mut RawInputDispatch,
    ) {
        let shift_held = mouse
            .modifiers
            .contains(crossterm::event::KeyModifiers::SHIFT);
        if mouse_reporting == MouseReporting::Off || shift_held {
            self.handle_terminal_selection_mouse(mouse);
        } else if !dispatch.is_scrolled_back {
            // SGR coordinates are screen-absolute; the child expects them
            // relative to the embedded terminal grid.
            if let Some(term_area) = self.mouse_layout.focused_term
                && let Some(translated) =
                    crate::raw_input::translate_sgr_mouse(raw, term_area.x, term_area.y)
                && self.write_into_focused_pty(&translated)
            {
                dispatch.forwarded.note(&translated);
            }
        }
    }

    fn execute_raw_input_actions(
        &mut self,
        actions: Vec<RawSeqAction>,
        dispatch: &mut RawInputDispatch,
    ) -> Option<RawBatchEnd> {
        let end = |should_exit, hand_on_after| {
            Some(RawBatchEnd {
                should_exit,
                hand_on_after,
            })
        };
        for (index, action) in actions.into_iter().enumerate() {
            match action {
                RawSeqAction::Intercept(Action::OpenMacroBar, ..) => {
                    // Stamp now: this arm can return without the tail stamp, and the
                    // id is resolved from `input_target`, which moves below.
                    dispatch.flush_and_stamp(self);
                    if dispatch.is_scrolled_back {
                        continue;
                    }
                    self.open_macro_bar();
                    self.raw_input_buf.clear();
                    self.raw_input_parser.clear();
                    return end(false, index);
                }
                // Reachable only while the take-over card covers this pane (see the
                // match above), where this key means something other than typing.
                RawSeqAction::Intercept(Action::FocusAgent, ..) => {
                    dispatch.flush_and_stamp(self);
                    self.take_over_focused_pty();
                    self.raw_input_buf.clear();
                    self.raw_input_parser.clear();
                    return end(false, index);
                }
                // Reachable only while another device drives the pty (see the match above).
                RawSeqAction::Intercept(Action::OpenPalette, ..) => {
                    dispatch.flush_and_stamp(self);
                    self.open_command_palette();
                    self.raw_input_buf.clear();
                    self.raw_input_parser.clear();
                    return end(false, index);
                }
                // In fullscreen the toggle means one thing: leave fullscreen.
                RawSeqAction::Intercept(Action::ToggleFullscreen, ..) => {
                    // Stamp before leaving interactive mode: that moves
                    // `input_target`, which is what resolves the id.
                    dispatch.flush_and_stamp(self);
                    self.exit_interactive_mode();
                    return end(false, index);
                }
                RawSeqAction::Intercept(Action::ScrollPageUp, _, raw, key) => {
                    self.route_raw_page_scroll(ScrollDirection::Up, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Intercept(Action::ScrollPageDown, _, raw, key) => {
                    self.route_raw_page_scroll(ScrollDirection::Down, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Intercept(Action::ScrollLineUp, scroll, raw, key) => {
                    self.route_raw_line_scroll(
                        ScrollDirection::Up,
                        scroll,
                        &raw,
                        key.as_ref(),
                        dispatch,
                    );
                }
                RawSeqAction::Intercept(Action::ScrollLineDown, scroll, raw, key) => {
                    self.route_raw_line_scroll(
                        ScrollDirection::Down,
                        scroll,
                        &raw,
                        key.as_ref(),
                        dispatch,
                    );
                }
                RawSeqAction::Intercept(Action::ScrollToBottom, scroll, raw, key) => {
                    self.route_raw_scroll_to_bottom(scroll, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Intercept(Action::ScrollToTop, scroll, raw, key) => {
                    self.route_raw_scroll_to_top(scroll, &raw, key.as_ref(), dispatch);
                }
                RawSeqAction::Mouse(mouse, raw) => {
                    match self.handle_raw_mouse(mouse, &raw, dispatch) {
                        RawInputFlow::Continue => {}
                        RawInputFlow::Return(should_exit) => {
                            return end(should_exit, index);
                        }
                    }
                }
                RawSeqAction::Intercept(_, _, raw, key) => {
                    // Unknown intercepted actions fall through to the child like a
                    // forwarded key, batched for one write; in scroll mode the batch is not flushed.
                    self.queue_for_child(key.as_ref(), &raw, dispatch);
                }
                RawSeqAction::Forward(raw) => dispatch.queue(&raw),
                RawSeqAction::ForwardKey(key, raw) => {
                    self.queue_for_child(Some(&key), &raw, dispatch);
                }
            }
        }

        None
    }

    /// Leave what followed a key that ended a raw-input batch early, the
    /// parser's unfinished tail included, for whichever reader takes input next.
    pub(super) fn hand_on_rest_of_read(&mut self, rest: Vec<Vec<u8>>, tail: &[u8]) {
        let mut bytes: Vec<u8> = rest.into_iter().flatten().collect();
        bytes.extend_from_slice(tail);
        self.raw_input_buf.clear();
        self.raw_input_parser.clear();
        self.raw_paste = super::RawPaste {
            program_in_paste: self.raw_paste.program_in_paste,
            ..super::RawPaste::default()
        };
        self.terminal_input.give_back(&bytes);
    }

    /// Process raw bytes already read from stdin. `poll_and_forward_raw_input`
    /// calls this; a test calls it directly without real stdin I/O.
    pub(crate) fn process_raw_input_bytes(&mut self, bytes: &[u8]) -> bool {
        #[cfg(test)]
        if RAW_BYTE_ASKS_TO_QUIT
            .get()
            .is_some_and(|quit| bytes.contains(&quit))
        {
            return true;
        }
        let sequences = self.parse_raw_input_sequences(bytes);
        let tail = self.raw_input_parser.pending().to_vec();
        let mut plan = self.classify_raw_input_sequences(&sequences);
        let actions = std::mem::take(&mut plan.actions);
        let paste = if plan.normalized_paste_forwarded {
            NormalizedPaste::Forwarded
        } else {
            NormalizedPaste::None
        };

        let is_scrolled_back = self.scroll_mode_active();
        self.reconcile_scroll_mode();
        let may_write_pty = is_scrolled_back || self.raw_input_batch_may_write(&actions);

        let mut dispatch = RawInputDispatch {
            forward_batch: Vec::new(),
            is_scrolled_back,
            may_write_pty,
            needs_selection_clear: false,
            forwarded: ForwardedInput::default(),
        };

        if let Some(end) = self.execute_raw_input_actions(actions, &mut dispatch) {
            if end.should_exit {
                return true;
            }
            let rest = sequences
                .into_iter()
                .skip(plan.origins[end.hand_on_after] + 1)
                .map(|parsed| parsed.bytes)
                .collect();
            self.hand_on_rest_of_read(rest, &tail);
            return false;
        }
        dispatch.finish(self, paste);

        false
    }

    /// Record input that reached the focused PTY so its output is not mistaken for
    /// work; typing and pointer reports stamp different windows. The accumulator is
    /// consumed, so early-return paths must stamp before they move `input_target`.
    fn stamp_forwarded_input(&mut self, forwarded: &mut ForwardedInput) {
        if !forwarded.any() {
            return;
        }
        let id = match self.input_target {
            // Stamp the FOCUSED tab, where the bytes went, not the session/Main id,
            // or an extra tab's suppression window is bumped.
            InputTarget::Agent => self
                .selected_session()
                .map(|s| s.id.clone())
                .map(|session_id| self.focused_tab_id(&session_id)),
            // A terminal keystroke stamps under the terminal id, as an agent keystroke
            // does, so its echo is not read as the terminal working.
            InputTarget::Terminal => self.active_terminal_id.clone(),
            _ => None,
        };
        if let Some(id) = id {
            if forwarded.typing {
                self.engine.note_pty_input(&id);
            }
            if let Some(window) = forwarded.pointer_window {
                self.engine.note_pty_pointer_window(&id, window);
            }
        }
        *forwarded = ForwardedInput::default();
    }

    /// Clear the attention flag on the agent the user is looking at: Center focused
    /// on that agent's live PTY, not a diff, with the host window focused and the
    /// attention grace elapsed. Called once per tick so viewing keeps it down.
    pub(crate) fn note_focused_agent_viewed(&mut self) {
        let grace = Duration::from_secs(self.engine.config.ui.attention_grace_seconds);
        if !self
            .terminal_focus
            .should_stamp_viewed(Instant::now(), grace)
        {
            return;
        }
        if self.focus == FocusPane::Center
            && matches!(self.center_mode, CenterMode::Agent)
            && self.agent_part_has_focus()
            && let Some(session_id) = self.selected_session().map(|s| s.id.clone())
        {
            let tab_id = self.focused_tab_id(&session_id);
            self.engine.note_agent_viewed(&tab_id);
        }
    }

    fn reset_project_browser_path_editor(&mut self) {
        if let PromptState::BrowseProjects {
            editing_path,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        {
            *editing_path = false;
            path_input.clear();
            tab_completions.clear();
            *tab_index = 0;
        }
        // A lookup still out was for the editor just closed, and so was a
        // folder check: leaving the editor abandons what it asked for.
        self.path_completion.ask = None;
        self.browser_add.checking = None;
    }

    /// What a completion key did. With no candidates yet it asks for them,
    /// and a forward Tab wants the first one applied when they land.
    fn handle_project_browser_completion_key(
        key: KeyEvent,
        path_input: &mut TextInput,
        tab_completions: &[String],
        tab_index: &mut usize,
    ) -> CompletionKey {
        if tab_completions.is_empty() {
            return CompletionKey::NeedsCandidates(
                if key.code == KeyCode::Tab && !is_reverse_tab(key) {
                    CompletionAnswer::ApplyFirst
                } else {
                    CompletionAnswer::List
                },
            );
        }
        if key.code == KeyCode::Up || is_reverse_tab(key) {
            if *tab_index == 0 {
                *tab_index = tab_completions.len().saturating_sub(1);
            } else {
                *tab_index -= 1;
            }
        } else if key.code == KeyCode::Down {
            *tab_index = (*tab_index + 1) % tab_completions.len();
        }
        if key.code == KeyCode::Tab
            && !is_reverse_tab(key)
            && let Some(completion) = tab_completions.get(*tab_index)
        {
            path_input.set_text(completion.clone());
            CompletionKey::Applied
        } else {
            CompletionKey::Moved
        }
    }

    fn handle_project_browser_path_editor_key(&mut self, key: KeyEvent) {
        let is_plain_char =
            matches!(key.code, KeyCode::Char(_)) && !key.modifiers.contains(KeyModifiers::CONTROL);
        let action = if is_plain_char {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Browser)
        };
        if matches!(action, Some(Action::ExitPathEditorOnProjectAdd)) || key.code == KeyCode::Esc {
            self.reset_project_browser_path_editor();
            return;
        }

        let mut add_path = None;
        let mut refresh_completions = false;
        let mut ask_first = None;
        if let PromptState::BrowseProjects {
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        {
            match key.code {
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                    match Self::handle_project_browser_completion_key(
                        key,
                        path_input,
                        tab_completions,
                        tab_index,
                    ) {
                        CompletionKey::Moved => {}
                        CompletionKey::Applied => refresh_completions = true,
                        CompletionKey::NeedsCandidates(on_answer) => {
                            ask_first = Some(on_answer);
                        }
                    }
                }
                KeyCode::Enter => add_path = Some(path_input.text.trim().to_string()),
                _ => refresh_completions = path_input.handle_key(key),
            }
        }
        if refresh_completions {
            self.refresh_path_editor_completions();
        }
        if let Some(on_answer) = ask_first {
            self.ask_for_path_completions(on_answer);
        }
        if let Some(path) = add_path {
            self.commit_browser_path(path);
        }
    }

    fn close_project_browser_prompt(&mut self) {
        if let PromptState::BrowseProjects {
            searching,
            filter,
            selected,
            ..
        } = &mut self.prompt
        {
            if exit_search_clearing_filter(searching, filter) {
                *selected = 0;
            } else {
                self.prompt = PromptState::None;
            }
        }
    }

    fn move_project_browser_selection(&mut self, direction: ScrollDirection) {
        let PromptState::BrowseProjects {
            entries,
            selected,
            filter,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        if direction == ScrollDirection::Up {
            *selected = selected.saturating_sub(1);
            return;
        }
        let filtered_len = if filter.is_empty() {
            entries.len()
        } else {
            let needle = filter.text.to_lowercase();
            entries
                .iter()
                .filter(|entry| entry.label.to_lowercase().contains(&needle))
                .count()
        };
        if *selected + 1 < filtered_len {
            *selected += 1;
        }
    }

    fn begin_project_browser_path_editor(&mut self) {
        if let PromptState::BrowseProjects {
            current_dir,
            editing_path,
            path_input,
            ..
        } = &mut self.prompt
        {
            *editing_path = true;
            let mut path = current_dir.to_string_lossy().to_string();
            if !path.ends_with('/') {
                path.push('/');
            }
            path_input.set_text(path);
        }
        self.refresh_path_editor_completions();
    }

    /// The one place the browse purpose is consulted when a folder is chosen: the
    /// current-directory key and the typed-path confirm both end here.
    fn commit_browser_path(&mut self, path: String) {
        let Some(purpose) = (match &self.prompt {
            PromptState::BrowseProjects { purpose, .. } => Some(*purpose),
            _ => None,
        }) else {
            return;
        };
        match purpose {
            BrowsePurpose::AddProject => self.add_project_from_browser_path(&path),
            BrowsePurpose::StandaloneAgent => self.open_standalone_agent_name_prompt(path),
        }
    }

    pub(super) fn add_project_browser_current_directory(&mut self) {
        let Some(path) = (match &self.prompt {
            PromptState::BrowseProjects { current_dir, .. } => {
                Some(current_dir.to_string_lossy().to_string())
            }
            _ => None,
        }) else {
            return;
        };
        self.commit_browser_path(path);
    }

    fn handle_project_browser_search_key(&mut self, key: KeyEvent) {
        if let PromptState::BrowseProjects {
            filter, selected, ..
        } = &mut self.prompt
            && filter.handle_key(key)
        {
            *selected = 0;
        }
    }

    /// Route a key for the standalone picker's two halves. The pane-focus keys and
    /// moving off the chooser's last row or the explorer's first move between them;
    /// a key either half binds stays that half's. True when it was used here.
    fn route_standalone_chooser_key(&mut self, key: KeyEvent) -> bool {
        let Some(chooser_focused) = self.standalone_chooser_focus() else {
            return false;
        };
        let explorer_searching = matches!(
            self.prompt,
            PromptState::BrowseProjects {
                searching: true,
                ..
            }
        );
        let in_field = if chooser_focused {
            matches!(
                &self.prompt,
                PromptState::BrowseProjects { project_chooser, .. }
                    if project_chooser.list.searching
            )
        } else {
            explorer_searching
        };
        let suppressed = binding_lookup_is_suppressed(
            key,
            if in_field {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        );
        let own = if chooser_focused {
            self.bindings
                .lookup(&key, BindingScope::ProjectChooser)
                .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
        } else {
            self.bindings.lookup(&key, BindingScope::Browser)
        };
        if !suppressed
            && own.is_none()
            && matches!(
                self.bindings.lookup(&key, BindingScope::Global),
                Some(Action::FocusNext | Action::FocusPrev)
            )
        {
            self.focus_standalone_picker(if chooser_focused {
                PickerHalf::Explorer
            } else {
                PickerHalf::Chooser
            });
            return true;
        }
        if chooser_focused {
            self.handle_standalone_chooser_key(key);
            return true;
        }
        let at_top = matches!(
            &self.prompt,
            PromptState::BrowseProjects { selected: 0, filter, .. } if filter.is_empty()
        );
        if at_top && !explorer_searching && !suppressed && own == Some(Action::MoveUp) {
            self.focus_standalone_picker(PickerHalf::Chooser);
            return true;
        }
        false
    }

    pub(super) fn handle_project_browser_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::BrowseProjects {
            editing_path,
            searching,
            ..
        } = &self.prompt
        else {
            return None;
        };
        let is_editing_path = *editing_path;
        let is_searching = *searching;

        if is_editing_path {
            self.handle_project_browser_path_editor_key(key);
            return Some(false);
        }

        if self.route_standalone_chooser_key(key) {
            return Some(false);
        }

        let action = if binding_lookup_is_suppressed(
            key,
            if is_searching {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Browser)
        };

        match action {
            Some(Action::CloseOverlay) => {
                self.close_project_browser_prompt();
            }
            Some(Action::SearchToggle) if !is_searching => {
                if let PromptState::BrowseProjects {
                    filter, searching, ..
                } = &mut self.prompt
                {
                    filter.move_end();
                    *searching = true;
                }
            }
            Some(Action::MoveDown) => {
                self.move_project_browser_selection(ScrollDirection::Down);
            }
            Some(Action::MoveUp) => {
                self.move_project_browser_selection(ScrollDirection::Up);
            }
            Some(Action::GoToPath) if !is_searching => {
                self.begin_project_browser_path_editor();
            }
            // Search suppresses the keys that belong to its caret before this
            // confirm action is resolved.
            Some(Action::OpenEntry) => {
                self.open_selected_browser_entry();
            }
            Some(Action::AddCurrentDir) if !is_searching => {
                self.add_project_browser_current_directory();
            }
            _ => {
                if is_searching {
                    self.handle_project_browser_search_key(key);
                }
            }
        }

        Some(false)
    }

    pub(super) fn handle_pick_project_prompt_key(&mut self, key: KeyEvent) -> Result<Option<bool>> {
        let PromptState::PickProject { list, .. } = &self.prompt else {
            return Ok(None);
        };
        let searching = list.searching;
        let action = if binding_lookup_is_suppressed(
            key,
            if searching {
                crate::app::modal::TextFieldFocus::Field
            } else {
                crate::app::modal::TextFieldFocus::Elsewhere
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings
                .lookup(&key, BindingScope::ProjectChooser)
                .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
        };
        let mut do_confirm = false;
        let mut go_standalone = false;
        if let PromptState::PickProject {
            entries,
            list,
            intent,
            ..
        } = &mut self.prompt
        {
            let visible_len = list.visible_indices(entries, pick_project_matches).len();
            match action {
                Some(Action::CloseOverlay) => {
                    if !list.exit_search_clearing_filter() {
                        self.prompt = PromptState::None;
                    }
                }
                Some(Action::SearchToggle) if !searching => list.begin_search(),
                Some(Action::Confirm) => do_confirm = true,
                Some(Action::NewStandaloneAgent) if *intent == ProjectChooserIntent::NewAgent => {
                    go_standalone = true;
                }
                Some(Action::MoveDown) => list.move_down(visible_len),
                Some(Action::MoveUp) => list.move_up(),
                _ if searching => {
                    list.edit_filter(|filter| filter.handle_key(key));
                }
                _ => {}
            }
        }
        if do_confirm {
            self.confirm_project_chooser_selection()?;
        }
        if go_standalone {
            self.open_new_standalone_agent();
        }
        Ok(Some(false))
    }

    pub(super) fn handle_add_project_failed_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::AddProjectFailed { .. }) {
            return None;
        }
        if self.scroll_error_dialog_for(&key) {
            return Some(false);
        }
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        if matches!(action, Some(Action::Confirm | Action::CloseOverlay))
            || key.code == KeyCode::Char(' ')
        {
            self.resolve_add_project_failed();
        }
        Some(false)
    }

    fn handle_confirm_delete_agent_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteAgent {
            focus,
            delete_worktree,
            delete_branch,
            delete_other_branches,
            offer,
            target,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        // A disabled box (git has not answered, or could not) is no stop.
        let branch_boxes = target.offers_branch_checkbox(if *delete_worktree {
            dux_core::engine::WorktreeOnDelete::Remove
        } else {
            dux_core::engine::WorktreeOnDelete::Keep
        });
        let ring = [
            (DeleteAgentFocus::Cancel, true),
            (DeleteAgentFocus::Delete, true),
            (
                DeleteAgentFocus::WorktreeCheckbox,
                target.offers_worktree_checkbox(),
            ),
            (
                DeleteAgentFocus::BranchCheckbox,
                branch_boxes && offer.current_answerable(),
            ),
            (
                DeleteAgentFocus::OtherBranchesCheckbox,
                branch_boxes && offer.others_answerable(),
            ),
            (
                DeleteAgentFocus::FolderCheckbox,
                target.offers_folder_checkbox(),
            ),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(direction) => *focus = next_focus(&ring, *focus, direction),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match *focus {
                DeleteAgentFocus::WorktreeCheckbox => {
                    *delete_worktree = !*delete_worktree;
                    // Unticking the worktree takes the branch box away; focus stays on
                    // the worktree box, which this arm ran from, never an unpainted control.
                }
                DeleteAgentFocus::BranchCheckbox => {
                    *delete_branch = Some(!offer.current_ticked(*delete_branch));
                }
                DeleteAgentFocus::OtherBranchesCheckbox => {
                    *delete_other_branches = Some(!offer.others_ticked(*delete_other_branches));
                }
                DeleteAgentFocus::FolderCheckbox => toggle_folder_box(target),
                DeleteAgentFocus::Cancel => {
                    return Some(self.resolve_confirm_delete_agent(ConfirmAnswer::Cancel));
                }
                DeleteAgentFocus::Delete => {
                    return Some(self.resolve_confirm_delete_agent(ConfirmAnswer::Confirm));
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_terminal_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteTerminal { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_delete_terminal(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_close_tab_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmCloseTab { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_close_tab(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_stop_tab_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmStopTab { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_stop_tab(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_detach_agent_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDetachAgent { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_detach_agent(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_recreate_working_copy_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmRecreateWorkingCopy {
            focus,
            restart_offer,
            restart_tabs,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        let ring = [
            (RecreateWorkingCopyFocus::Cancel, true),
            (RecreateWorkingCopyFocus::Recreate, true),
            (
                RecreateWorkingCopyFocus::RestartCheckbox,
                !restart_offer.is_empty(),
            ),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(direction) => *focus = next_focus(&ring, *focus, direction),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match *focus {
                RecreateWorkingCopyFocus::RestartCheckbox => *restart_tabs = !*restart_tabs,
                RecreateWorkingCopyFocus::Cancel => {
                    return Some(self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Cancel));
                }
                RecreateWorkingCopyFocus::Recreate => {
                    return Some(
                        self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Confirm),
                    );
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_checkout_default_branch_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmCheckoutDefaultBranch { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            // Escape is a cancel, and a cancel says so.
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_checkout_default_branch(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_checkout_default_branch(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_project_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteProject { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            // Escape is a cancel, and a cancel says so.
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_delete_project(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_delete_project(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_remove_project_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmRemoveProject { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            // Escape is a cancel, and a cancel says so.
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_remove_project(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_remove_project(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_quit_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmQuit { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_quit(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_discard_file_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDiscardFile { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_discard_file(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_initial_commit_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmCreateInitialCommit { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                self.resolve_confirm_create_initial_commit(ConfirmAnswer::Cancel);
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                self.resolve_confirm_create_initial_commit(answer);
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_init_repo_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmInitRepo { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                self.resolve_confirm_init_repo(ConfirmAnswer::Cancel);
            }
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                self.resolve_confirm_init_repo(answer);
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_non_default_branch_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmNonDefaultBranch {
            focus,
            kind,
            checkout_default,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        let has_checkbox = matches!(kind, BranchWarningKind::Known { .. });
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(direction) => {
                *focus = next_focus(
                    &[
                        (ConfirmNonDefaultBranchFocus::Cancel, true),
                        (ConfirmNonDefaultBranchFocus::Add, true),
                        (ConfirmNonDefaultBranchFocus::Checkbox, has_checkbox),
                    ],
                    *focus,
                    direction,
                );
            }
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match *focus {
                ConfirmNonDefaultBranchFocus::Checkbox => {
                    *checkout_default = !*checkout_default;
                }
                ConfirmNonDefaultBranchFocus::Cancel => self.prompt = PromptState::None,
                ConfirmNonDefaultBranchFocus::Add => {
                    return Some(self.resolve_confirm_non_default_branch());
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_use_existing_branch_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmUseExistingBranch { focus, .. } = &mut self.prompt else {
            return None;
        };
        let answer = focus.answer();
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::MoveFocus(_) => *focus = focus.toggled(),
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => {
                return Some(self.resolve_confirm_use_existing_branch(answer));
            }
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_worktree_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteWorktree(prompt) = &mut self.prompt else {
            return None;
        };
        let ring = [
            (DeleteWorktreeFocus::Cancel, true),
            (DeleteWorktreeFocus::Delete, true),
            (DeleteWorktreeFocus::Checkbox, prompt.has_branch_checkbox()),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                let previous = prompt.previous.clone();
                self.prompt = PromptState::ManageWorktrees(previous);
            }
            ModalKeyStep::MoveFocus(direction) => {
                prompt.focus = next_focus(&ring, prompt.focus, direction);
            }
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match prompt.focus {
                DeleteWorktreeFocus::Checkbox => {
                    prompt.delete_branch = !prompt.delete_branch;
                }
                DeleteWorktreeFocus::Cancel => {
                    return Some(self.resolve_confirm_delete_worktree(ConfirmAnswer::Cancel));
                }
                DeleteWorktreeFocus::Delete => {
                    return Some(self.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm));
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    fn handle_confirm_delete_leftover_folder_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::ConfirmDeleteLeftoverFolder(prompt) = &mut self.prompt else {
            return None;
        };
        let ring = [
            (DeleteWorktreeFocus::Cancel, true),
            (DeleteWorktreeFocus::Delete, true),
            (DeleteWorktreeFocus::Checkbox, prompt.has_branch_checkbox()),
        ];
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        match modal_key_step(action, key, crate::app::modal::TextFieldFocus::Elsewhere) {
            ModalKeyStep::Close => {
                return Some(self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Cancel));
            }
            ModalKeyStep::MoveFocus(direction) => {
                prompt.focus = next_focus(&ring, prompt.focus, direction);
            }
            ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus => match prompt.focus {
                DeleteWorktreeFocus::Checkbox => {
                    prompt.delete_branches = !prompt.delete_branches;
                }
                DeleteWorktreeFocus::Cancel => {
                    return Some(
                        self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Cancel),
                    );
                }
                DeleteWorktreeFocus::Delete => {
                    return Some(
                        self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Confirm),
                    );
                }
            },
            ModalKeyStep::FallThroughToField => {}
        }
        Some(false)
    }

    pub(super) fn handle_confirmation_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(exit) = self.handle_confirm_delete_worktree_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_leftover_folder_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_change_base_branch_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_kill_running_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_agent_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_terminal_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_close_tab_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_stop_tab_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_detach_agent_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_recreate_working_copy_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_checkout_default_branch_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_delete_project_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_remove_project_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_quit_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_discard_file_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_initial_commit_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_init_repo_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_confirm_non_default_branch_prompt_key(key) {
            return Some(exit);
        }
        self.handle_confirm_use_existing_branch_prompt_key(key)
    }

    /// The standalone-agent name field and, for a new folder, its pet-name box and
    /// button on to the browser: close abandons, confirm creates or presses, Space
    /// flips the box, and the focus keys move between controls.
    pub(super) fn handle_name_standalone_agent_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> Option<bool> {
        let PromptState::NameStandaloneAgent { focus, folder, .. } = &self.prompt else {
            return None;
        };
        let focus = *focus;
        let field_focused = focus == NameStandaloneAgentFocus::Input;
        let new_folder = *folder == StandaloneFolder::New;
        let field = if field_focused {
            crate::app::modal::TextFieldFocus::Field
        } else {
            crate::app::modal::TextFieldFocus::Elsewhere
        };
        let action = if binding_lookup_is_suppressed(key, field, self.extended_keys) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match (modal_key_step(action, key, field), focus) {
            (ModalKeyStep::Close, _) => self.prompt = PromptState::None,
            (
                ModalKeyStep::Confirm,
                NameStandaloneAgentFocus::Input | NameStandaloneAgentFocus::RandomizedNameCheckbox,
            ) => self.confirm_standalone_agent_name(),
            (ModalKeyStep::ActivateFocus, NameStandaloneAgentFocus::RandomizedNameCheckbox) => {
                self.toggle_name_standalone_agent_randomized_name();
            }
            (
                ModalKeyStep::Confirm | ModalKeyStep::ActivateFocus,
                NameStandaloneAgentFocus::UseExistingFolder,
            ) => self.open_standalone_agent_browser(),
            (ModalKeyStep::ActivateFocus, NameStandaloneAgentFocus::Input) => {}
            (ModalKeyStep::MoveFocus(direction), _) => {
                if let PromptState::NameStandaloneAgent { focus, .. } = &mut self.prompt {
                    *focus = next_focus(
                        &[
                            (NameStandaloneAgentFocus::Input, true),
                            (NameStandaloneAgentFocus::RandomizedNameCheckbox, new_folder),
                            (NameStandaloneAgentFocus::UseExistingFolder, new_folder),
                        ],
                        *focus,
                        direction,
                    );
                }
            }
            (ModalKeyStep::FallThroughToField, _) => {
                if field_focused
                    && let PromptState::NameStandaloneAgent { input, .. } = &mut self.prompt
                {
                    input.handle_key(key);
                }
            }
        }
        Some(false)
    }

    pub(super) fn handle_rename_session_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        let PromptState::RenameSession { focus, .. } = &self.prompt else {
            return None;
        };
        let checkbox_focused = *focus == RenameSessionFocus::RenameBranchCheckbox;
        let action = if binding_lookup_is_suppressed(
            key,
            if checkbox_focused {
                crate::app::modal::TextFieldFocus::Elsewhere
            } else {
                crate::app::modal::TextFieldFocus::Field
            },
            self.extended_keys,
        ) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match modal_key_step(
            action,
            key,
            if checkbox_focused {
                crate::app::modal::TextFieldFocus::Elsewhere
            } else {
                crate::app::modal::TextFieldFocus::Field
            },
        ) {
            ModalKeyStep::Close => self.prompt = PromptState::None,
            ModalKeyStep::Confirm => {
                let PromptState::RenameSession {
                    session_id,
                    input,
                    rename_branch,
                    branch_named,
                    ..
                } = &self.prompt
                else {
                    unreachable!()
                };
                let id = session_id.clone();
                let new_name = input.text.clone();
                let also_rename_branch = *rename_branch && *branch_named;
                // The dialog stays up, and says why, rather than closing on a
                // refusal the user would then have to open it again to fix.
                if also_rename_branch && new_name.trim().is_empty() {
                    self.set_error(dux_core::engine::branch_rename_refusal(
                        &dux_core::engine::BranchRenameRejection::EmptyName,
                    ));
                    return Some(false);
                }
                // Any other refusal keeps it up too, with the name as typed.
                if self.apply_rename_session(
                    &id,
                    &new_name,
                    if also_rename_branch {
                        dux_core::engine::BranchRename::AlsoTheBranch
                    } else {
                        dux_core::engine::BranchRename::NameOnly
                    },
                ) {
                    self.prompt = PromptState::None;
                }
            }
            ModalKeyStep::MoveFocus(direction) => self.focus_next_rename_session_control(direction),
            ModalKeyStep::ActivateFocus if checkbox_focused => {
                self.toggle_rename_session_branch();
            }
            ModalKeyStep::ActivateFocus => {}
            ModalKeyStep::FallThroughToField => {
                if !checkbox_focused
                    && let PromptState::RenameSession { input, .. } = &mut self.prompt
                {
                    input.handle_key(key);
                }
            }
        }
        Some(false)
    }

    fn create_agent_request_message(
        request: &CreateAgentRequest,
        name: &str,
    ) -> dux_core::status_text::StatusText {
        match request {
            CreateAgentRequest::NewProject { project, .. } => dux_core::status_text![
                "Creating a new agent worktree ",
                q(name),
                " for project ",
                q(&project.name),
                " and launching a fresh session..."
            ],
            CreateAgentRequest::PullRequest {
                project, number, ..
            } => dux_core::status_text![
                "Creating a new agent worktree ",
                q(name),
                " from ",
                n(format!("PR #{number}")),
                " for project ",
                q(&project.name),
                " and launching a fresh session..."
            ],
            CreateAgentRequest::Standalone { folder, .. } => dux_core::status_text![
                "Creating a standalone agent ",
                q(name),
                " in ",
                q(dux_core::home_path::shorten_home(folder)),
                "..."
            ],
            CreateAgentRequest::StandaloneInNewFolder { root, .. } => dux_core::status_text![
                "Creating the folder ",
                q(dux_core::home_path::shorten_home(
                    &dux_core::agent_folders::folder_path_for(root, name)
                )),
                " and a standalone agent ",
                q(name),
                " in it..."
            ],
            CreateAgentRequest::ForkSession { source_label, .. } => dux_core::status_text![
                "Forking agent ",
                q(source_label),
                " as ",
                q(name),
                " by cloning its current worktree contents into a fresh session..."
            ],
            CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path,
                ..
            } => dux_core::status_text![
                "Starting agent ",
                q(name),
                " in existing worktree ",
                n(worktree_path.display()),
                " for project ",
                q(&project.name),
                "..."
            ],
            CreateAgentRequest::ForkExternalWorktree {
                project,
                source_label,
                ..
            } => dux_core::status_text![
                "Copying external worktree ",
                q(source_label),
                " into a managed worktree ",
                q(name),
                " for project ",
                q(&project.name),
                "..."
            ],
        }
    }

    fn confirm_name_new_agent_prompt(&mut self) -> Result<()> {
        let name = match &self.prompt {
            PromptState::NameNewAgent { input, .. } => input.text.trim().to_string(),
            _ => return Ok(()),
        };
        if name.is_empty() {
            self.set_error("Agent name cannot be empty.");
            return Ok(());
        }
        if !git::is_valid_agent_name(&name) {
            self.set_error(git::invalid_agent_name_refusal(&name));
            return Ok(());
        }

        // The question stays up, with what was typed, until the box is ticked:
        // making the copy is the thing the user has to say yes to.
        if let PromptState::NameNewAgent {
            review_copy: Some(question),
            focus,
            ..
        } = &mut self.prompt
            && !question.agreed
        {
            *focus = NameNewAgentFocus::ReviewCopyCheckbox;
            self.set_error(
                "This agent needs a separate review copy of the pull request. Tick Create a review copy to go ahead, or cancel.",
            );
            return Ok(());
        }

        let old_prompt = std::mem::replace(&mut self.prompt, PromptState::None);
        let PromptState::NameNewAgent {
            mut request,
            copy_changes,
            review_copy,
            ..
        } = old_prompt
        else {
            unreachable!()
        };
        if let CreateAgentRequest::NewProject {
            copy_uncommitted_changes,
            ..
        } = &mut request
        {
            *copy_uncommitted_changes = copy_changes;
        }
        if let (
            CreateAgentRequest::PullRequest {
                review_copy: consent,
                ..
            },
            Some(question),
        ) = (&mut request, review_copy)
        {
            *consent = dux_core::worker::ReviewCopyConsent::Warned(question.warned);
        }

        if let CreateAgentRequest::NewProject { project, .. } = &request {
            // Whether the name is taken asks git, so it is asked on a worker
            // and the create (or the question about attaching) follows.
            let repo_path = std::path::PathBuf::from(&project.path);
            let branch = name.clone();
            self.spawn_ui_job(
                crate::app::ui_jobs::UiJob {
                    busy: dux_core::status_text![
                        "Checking whether a branch named ",
                        q(name.clone()),
                        " already exists\u{2026}"
                    ],
                    stopped: dux_core::status_text![
                        "dux could not check whether a branch named ",
                        q(&name),
                        " already exists, so the agent was not created; dux.log has the details."
                    ],
                },
                move || git::create_agent_branch_preflight(&repo_path, &branch),
                move |app: &mut App, plan: Option<git::CreateAgentBranchPlan>| {
                    if let Some(plan) = plan {
                        app.continue_create_agent_after_preflight(request, name, plan);
                    }
                },
            );
            return Ok(());
        }

        let message = Self::create_agent_request_message(&request, &name);
        set_create_agent_request_custom_name(&mut request, name);
        self.dispatch_create_agent_request(request, message)
    }

    /// A new agent's create once git has said whether its name is a branch already:
    /// a taken name asks whether to attach, anything else creates.
    fn continue_create_agent_after_preflight(
        &mut self,
        mut request: CreateAgentRequest,
        name: String,
        plan: git::CreateAgentBranchPlan,
    ) {
        // The project as it is now: its base or provider may have changed
        // while git was asked, and the create follows what is in force.
        if let CreateAgentRequest::NewProject { project, .. } = &mut request {
            let Some(current) = self.engine.projects.iter().find(|p| p.id == project.id) else {
                self.set_error(dux_core::status_text![
                    "Agent ",
                    q(&name),
                    " was not created: project ",
                    q(&project.name),
                    " is no longer in the workspace."
                ]);
                return;
            };
            *project = current.clone();
        }
        if let git::CreateAgentBranchPlan::ExistingBranch { location } = plan {
            if let Some(blocker) = self.job_dialog_blocker() {
                self.set_status_text(
                    StatusTone::Warning,
                    dux_core::status_text![
                        "Agent ",
                        q(&name),
                        " was not created: a branch with that name already exists, \
                         and attaching to it needs your confirmation, which was not asked because ",
                        blocker,
                        ". Create the agent again to be asked."
                    ],
                );
                return;
            }
            set_create_agent_request_custom_name(&mut request, name.clone());
            self.prompt = PromptState::ConfirmUseExistingBranch {
                request,
                branch_name: name,
                location,
                focus: ConfirmFocus::Cancel,
            };
            return;
        }
        let message = Self::create_agent_request_message(&request, &name);
        set_create_agent_request_custom_name(&mut request, name);
        if let Err(error) = self.dispatch_create_agent_request(request, message) {
            self.set_error(format!("{error:#}"));
        }
    }

    pub(super) fn handle_name_new_agent_prompt_key(
        &mut self,
        key: KeyEvent,
    ) -> Result<Option<bool>> {
        let PromptState::NameNewAgent { focus, .. } = &self.prompt else {
            return Ok(None);
        };
        let checkbox_focused = matches!(
            focus,
            NameNewAgentFocus::RandomizedNameCheckbox
                | NameNewAgentFocus::CopyChangesCheckbox
                | NameNewAgentFocus::ReviewCopyCheckbox
        );
        let action = if !checkbox_focused && text_field_owns_key(key, self.extended_keys) {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };
        match action {
            Some(Action::CloseOverlay) => self.prompt = PromptState::None,
            Some(Action::ToggleSelection) => {
                self.focus_next_name_new_agent_control(focus_move_step(key));
            }
            Some(Action::Confirm) => self.confirm_name_new_agent_prompt()?,
            _ if checkbox_focused && key.code == KeyCode::Char(' ') => {
                self.toggle_focused_name_new_agent_checkbox();
            }
            _ if !checkbox_focused => {
                if let PromptState::NameNewAgent { input, .. } = &mut self.prompt {
                    input.handle_key(key);
                }
            }
            _ => {}
        }
        Ok(Some(false))
    }

    fn handle_form_prompt_key(&mut self, key: KeyEvent) -> Result<Option<bool>> {
        if matches!(self.prompt, PromptState::EditMacros { .. }) {
            self.handle_edit_macros_key(key);
            return Ok(Some(false));
        }
        if let Some(exit) = self.handle_pull_request_input_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_attach_pull_request_input_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_name_new_agent_prompt_key(key)? {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_clone_project_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_name_standalone_agent_prompt_key(key) {
            return Ok(Some(exit));
        }
        Ok(self.handle_rename_session_prompt_key(key))
    }

    fn handle_monitoring_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(exit) = self.handle_resource_monitor_prompt_key(key) {
            return Some(exit);
        }
        self.handle_debug_input_prompt_key(key)
    }

    fn handle_picker_prompt_key(&mut self, key: KeyEvent) -> Result<Option<bool>> {
        if let Some(exit) = self.handle_command_palette_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_kill_running_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_project_browser_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pick_editor_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_manage_worktrees_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_leftover_folder_actions_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pick_project_worktree_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pick_project_prompt_key(key)? {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_project_actions_prompt_key(key)? {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_change_base_branch_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(which) = provider_picker_kind(&self.prompt) {
            return Ok(Some(self.handle_provider_picker_key(key, which)));
        }
        if let Some(exit) = self.handle_set_tailscale_mode_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_pull_requests_prompt_key(key) {
            return Ok(Some(exit));
        }
        if let Some(exit) = self.handle_change_theme_prompt_key(key) {
            return Ok(Some(exit));
        }
        Ok(self.handle_startup_logs_prompt_key(key))
    }

    fn handle_notice_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let Some(exit) = self.handle_config_reload_failed_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_add_project_failed_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_first_load_prompt_key(key) {
            return Some(exit);
        }
        if let Some(exit) = self.handle_project_info_prompt_key(key) {
            return Some(exit);
        }
        self.handle_agent_info_prompt_key(key)
    }

    pub(super) fn handle_prompt_key(&mut self, key: KeyEvent) -> Result<bool> {
        let result = self.dispatch_prompt_key(key);
        // A key that closed or replaced a Confirm dialog takes its body scroll
        // with it, before any frame is drawn.
        self.forget_confirm_scroll_of_a_closed_dialog();
        result
    }

    fn dispatch_prompt_key(&mut self, key: KeyEvent) -> Result<bool> {
        // Any keystroke cancels a held mouse press, preventing its release from
        // firing an action after the user has switched to the keyboard.
        self.pressed_button = None;

        // A Confirm dialog whose body is taller than the screen scrolls it
        // first; one that fits keeps every key it had.
        if self.scroll_confirm_body_for(&key) {
            return Ok(false);
        }

        if let Some(should_exit) = self.handle_monitoring_prompt_key(key) {
            return Ok(should_exit);
        }

        if let Some(should_exit) = self.handle_picker_prompt_key(key)? {
            return Ok(should_exit);
        }

        if let Some(focus) = configure_focus(&self.prompt) {
            return self.handle_configure_modal_key(key, focus);
        }

        if let Some(should_exit) = self.handle_notice_prompt_key(key) {
            return Ok(should_exit);
        }

        if let Some(should_exit) = self.handle_confirmation_prompt_key(key) {
            return Ok(should_exit);
        }

        if let Some(should_exit) = self.handle_form_prompt_key(key)? {
            return Ok(should_exit);
        }

        Ok(false)
    }

    /// Whether the macro editor's multiline body is engaged for typing. The engage
    /// step exists because Enter is both content in a multiline field and the confirm
    /// key in every modal; Tab is not content, so the mode is not built around it.
    pub(super) fn macro_text_engaged(&self) -> bool {
        self.input_target == InputTarget::MacroText
    }

    /// The macro editor's current focus, or `None` when the editor is not open.
    fn macro_edit_focus(&self) -> Option<MacroEditFocus> {
        match &self.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                pending_delete: None,
                ..
            } => Some(state.focus),
            _ => None,
        }
    }

    pub(super) fn handle_edit_macros_key(&mut self, key: KeyEvent) -> bool {
        if matches!(
            self.prompt,
            PromptState::EditMacros {
                pending_delete: Some(_),
                ..
            }
        ) {
            return self.handle_confirm_delete_macro_key(key);
        }

        if let Some(focus) = self.macro_edit_focus() {
            return self.handle_macro_editor_key(key, focus);
        }

        let PromptState::EditMacros {
            entries,
            selected,
            editing,
            ..
        } = &mut self.prompt
        else {
            return false;
        };

        // ── List view: an ordinary Picker ─────────────────────────────────
        // Every key resolves through the bindings, as the provider and theme pickers
        // do, so a rebind cannot leave the footer naming one key and the modal another.
        let action = self
            .bindings
            .lookup(&key, BindingScope::MacroList)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Palette))
            .or_else(|| self.bindings.lookup(&key, BindingScope::Dialog));
        match action {
            Some(Action::CloseOverlay) => {
                self.prompt = PromptState::None;
            }
            Some(Action::MoveDown) if !entries.is_empty() && *selected + 1 < entries.len() => {
                *selected += 1;
            }
            Some(Action::MoveUp) if *selected > 0 => {
                *selected -= 1;
            }
            Some(Action::Confirm) => {
                self.open_selected_macro_for_edit();
            }
            Some(Action::NewMacro) => {
                *editing = Some(MacroEditState {
                    id: None,
                    name_input: TextInput::new(),
                    text_input: TextInput::new().with_multiline(8),
                    surface: MacroSurface::default(),
                    focus: MacroEditFocus::Name,
                });
            }
            Some(Action::DeleteMacro) => {
                // Stage confirmation for deleting the selected macro.
                if let Some((name, _, _)) = entries.get(*selected) {
                    let name = name.clone();
                    let PromptState::EditMacros { pending_delete, .. } = &mut self.prompt else {
                        return false;
                    };
                    *pending_delete = Some(PendingMacroDelete {
                        name,
                        focus: ConfirmFocus::Cancel,
                    });
                }
            }
            _ => {}
        }
        false
    }

    /// Open the highlighted macro in the editor. Shared by the confirm key and
    /// by a double click on the row, so the two cannot drift.
    pub(super) fn open_selected_macro_for_edit(&mut self) {
        let PromptState::EditMacros {
            entries,
            selected,
            editing,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        let Some((name, text, surface)) = entries.get(*selected) else {
            return;
        };
        let name = name.clone();
        let text = text.clone();
        let surface = *surface;
        *editing = Some(MacroEditState {
            id: Some(name.clone()),
            name_input: TextInput::with_text(name),
            text_input: TextInput::with_text(text).with_multiline(8),
            surface,
            focus: MacroEditFocus::Name,
        });
    }

    /// Move the macro list's selection cursor, as a click on a row does.
    pub(super) fn set_macro_list_selection(&mut self, index: usize) {
        if let PromptState::EditMacros {
            entries, selected, ..
        } = &mut self.prompt
            && index < entries.len()
        {
            *selected = index;
        }
    }

    /// The macro editor's key handling: movement moves focus, Space acts on what has
    /// focus, and Escape cancels except inside the engaged body, where it only leaves
    /// edit mode; `configure_startup_command_escape_exits_edit_mode_only` pins that.
    fn handle_macro_editor_key(&mut self, key: KeyEvent, focus: MacroEditFocus) -> bool {
        // ── The engaged body owns every key but the exit binding ──────────
        if focus == MacroEditFocus::Text && self.macro_text_engaged() {
            if let Some(Action::ExitCommitInput) =
                self.bindings.lookup(&key, BindingScope::CommitInput)
            {
                self.input_target = InputTarget::None;
                return false;
            }
            let clear = matches!(
                self.bindings.lookup(&key, BindingScope::CommitInput),
                Some(Action::ClearTextField)
            );
            if let Some(state) = self.macro_edit_state_mut() {
                if clear {
                    state.text_input.clear();
                } else {
                    state.text_input.handle_key(key);
                }
            }
            return false;
        }

        // A focused text field owns plain characters and horizontal arrows, so those
        // never reach the bindings; an unengaged body owns nothing, so movement works.
        let owned_by_field = focus.owns_keys(if self.macro_text_engaged() {
            FieldEngagement::Engaged
        } else {
            FieldEngagement::Unengaged
        }) && text_field_owns_key(key, self.extended_keys);
        let action = if owned_by_field {
            None
        } else {
            self.bindings.lookup(&key, BindingScope::Dialog)
        };

        // Space is hardcoded, never a binding: it is the universal "act on the
        // focused control" key.
        let is_space = key.code == KeyCode::Char(' ');

        match action {
            Some(Action::CloseOverlay) => {
                self.cancel_macro_edit();
                return false;
            }
            Some(Action::ToggleSelection) => {
                self.focus_next_macro_edit_control(focus_move_step(key));
                return false;
            }
            Some(Action::ClearTextField) if focus == MacroEditFocus::Text => {
                // "Empty the focused full-text field" applies to the body whether or
                // not it is engaged, so this arm sits outside the engaged branch.
                if let Some(state) = self.macro_edit_state_mut() {
                    state.text_input.clear();
                }
                return false;
            }
            Some(Action::Confirm) => {
                // Enter on the unengaged body engages it: once engaged Enter is
                // content, so Save carries submit. From the name field, selector, or Save it submits.
                match focus {
                    MacroEditFocus::Cancel => self.cancel_macro_edit(),
                    MacroEditFocus::Text => self.engage_macro_text(),
                    _ => self.save_macro_edit(),
                }
                return false;
            }
            _ => {}
        }

        match focus {
            MacroEditFocus::Surface if is_space => {
                if let Some(state) = self.macro_edit_state_mut() {
                    state.surface = state.surface.next();
                }
            }
            MacroEditFocus::Cancel if is_space => self.cancel_macro_edit(),
            MacroEditFocus::Save if is_space => self.save_macro_edit(),
            MacroEditFocus::Name => {
                if let Some(state) = self.macro_edit_state_mut() {
                    state.name_input.handle_key(key);
                }
            }
            MacroEditFocus::Text => {
                // Engaging is an explicit act, never a side effect of typing; resolving
                // `EngageCommitInput` through the bindings gives the default `i` and honours a rebind.
                if matches!(
                    self.bindings.lookup(&key, BindingScope::Files),
                    Some(Action::EngageCommitInput)
                ) {
                    self.engage_macro_text();
                }
            }
            MacroEditFocus::Surface | MacroEditFocus::Cancel | MacroEditFocus::Save => {}
        }
        false
    }

    /// The three `Configure*` modals' key handling: an engaged field owns every key
    /// but the exit binding, movement moves focus, Space acts on focus, and Escape
    /// abandons or, inside the engaged field, only leaves edit mode.
    pub(super) fn handle_configure_modal_key(
        &mut self,
        key: KeyEvent,
        focus: ConfigureFieldFocus,
    ) -> Result<bool> {
        // ── The engaged field owns every key but the exit binding ─────────
        if self.input_target == InputTarget::StartupCommand {
            self.handle_startup_command_input_key(key);
            return Ok(false);
        }

        // "Empty the focused full-text field" applies only when the body has focus;
        // answering from every stop would read as a modal-wide clear.
        if focus == ConfigureFieldFocus::Input
            && matches!(
                self.bindings.lookup(&key, BindingScope::Dialog),
                Some(Action::ClearTextField)
            )
        {
            if let Some(input) = configure_project_text_input_mut(&mut self.prompt) {
                input.clear();
            }
            return Ok(false);
        }

        // An unengaged full-text field takes no keystrokes, so movement keys and
        // plain characters are the modal's while it is unengaged.
        let action = self
            .bindings
            .lookup(&key, BindingScope::Palette)
            .or_else(|| self.bindings.lookup(&key, BindingScope::Dialog));

        // Space is hardcoded, never a binding: it is the universal "act on the
        // focused control" key.
        let is_space = key.code == KeyCode::Char(' ');

        match action {
            Some(Action::CloseOverlay) => {
                self.cancel_configure_modal();
                return Ok(false);
            }
            Some(Action::ToggleSelection) => {
                self.focus_next_configure_control(focus_move_step(key));
                return Ok(false);
            }
            Some(Action::Confirm) => {
                // Confirm on the body engages it: once engaged Enter is content, so
                // Save carries submit; on Cancel and Save it acts directly.
                match focus {
                    ConfigureFieldFocus::Input => self.engage_configure_field(),
                    ConfigureFieldFocus::Cancel => self.cancel_configure_modal(),
                    ConfigureFieldFocus::Save => self.apply_configure_modal()?,
                }
                return Ok(false);
            }
            _ => {}
        }

        match focus {
            ConfigureFieldFocus::Cancel if is_space => self.cancel_configure_modal(),
            ConfigureFieldFocus::Save if is_space => self.apply_configure_modal()?,
            ConfigureFieldFocus::Input => {
                // Resolve the vim-style engage binding rather than hardcoding it:
                // `EngageCommitInput` defaults to `i`, so this gives the vim key.
                if matches!(
                    self.bindings.lookup(&key, BindingScope::Files),
                    Some(Action::EngageCommitInput)
                ) {
                    self.engage_configure_field();
                }
            }
            ConfigureFieldFocus::Cancel | ConfigureFieldFocus::Save => {}
        }
        Ok(false)
    }

    /// Start editing the configure modal's full-text field, caret at the end.
    fn engage_configure_field(&mut self) {
        self.input_target = InputTarget::StartupCommand;
        set_configure_focus(&mut self.prompt, ConfigureFieldFocus::Input);
        if let Some(input) = configure_project_text_input_mut(&mut self.prompt) {
            input.move_end();
        }
    }

    /// Move focus between the configure controls; leaving the field drops edit mode,
    /// so a button never sits focused behind a swallowing field.
    fn focus_next_configure_control(&mut self, direction: FocusStep) {
        self.input_target = InputTarget::None;
        if let Some(focus) = configure_focus(&self.prompt) {
            set_configure_focus(&mut self.prompt, focus.step(direction));
        }
    }

    /// Point focus at one control, for the mouse. Focusing anything other than
    /// the field leaves edit mode.
    pub(super) fn focus_configure_control(&mut self, focus: ConfigureFieldFocus) {
        if focus != ConfigureFieldFocus::Input {
            self.input_target = InputTarget::None;
        }
        set_configure_focus(&mut self.prompt, focus);
    }

    /// Abandon the configure modal. Writes nothing: Escape never saves. One
    /// opened from a project's action list steps back to it.
    pub(super) fn cancel_configure_modal(&mut self) {
        let return_to = super::project_actions::configure_return_to(&mut self.prompt);
        self.prompt = PromptState::None;
        self.input_target = InputTarget::None;
        self.return_to_project_actions(return_to);
    }

    /// Commit whichever configure modal is open.
    pub(super) fn apply_configure_modal(&mut self) -> Result<()> {
        match self.prompt {
            PromptState::ConfigureGlobalEnv { .. } => self.apply_configure_global_env(),
            PromptState::ConfigureProjectEnv { .. } => self.apply_configure_project_env(),
            PromptState::ConfigureStartupCommand { .. } => self.apply_configure_startup_command(),
            _ => Ok(()),
        }
    }

    pub(super) fn macro_edit_state_mut(&mut self) -> Option<&mut MacroEditState> {
        match &mut self.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                ..
            } => Some(state),
            _ => None,
        }
    }

    /// Move focus between the macro editor's controls; leaving the body drops edit
    /// mode, so no other control sits focused behind a swallowing body.
    pub(super) fn focus_next_macro_edit_control(&mut self, direction: FocusStep) {
        self.input_target = InputTarget::None;
        if let Some(state) = self.macro_edit_state_mut() {
            state.focus = state.focus.step(direction);
        }
    }

    /// Point focus at one control, for the mouse. Focusing anything other than
    /// the body leaves edit mode.
    pub(super) fn focus_macro_edit_control(&mut self, focus: MacroEditFocus) {
        if focus != MacroEditFocus::Text {
            self.input_target = InputTarget::None;
        }
        if let Some(state) = self.macro_edit_state_mut() {
            state.focus = focus;
        }
    }

    /// Start editing the macro body, caret at the end.
    fn engage_macro_text(&mut self) {
        self.input_target = InputTarget::MacroText;
        if let Some(state) = self.macro_edit_state_mut() {
            state.focus = MacroEditFocus::Text;
            state.text_input.move_end();
        }
    }

    /// Abandon the edit and return to the macro list. Writes nothing.
    pub(super) fn cancel_macro_edit(&mut self) {
        if self.macro_text_engaged() {
            self.input_target = InputTarget::None;
        }
        if let PromptState::EditMacros { editing, .. } = &mut self.prompt {
            *editing = None;
        }
    }

    /// Write the edited macro to config and return to the list; refuses, saying why,
    /// on an empty name or body or a name another macro already uses.
    pub(super) fn save_macro_edit(&mut self) {
        let Some(state) = self.macro_edit_state_mut() else {
            return;
        };
        let name = state.name_input.text.trim().to_string();
        let text = state.text_input.text.clone();
        let surface = state.surface;
        let old_id = state.id.clone();

        if name.is_empty() {
            self.set_warning("A macro needs a name before it can be saved.");
            return;
        }
        if text.is_empty() {
            self.warn_macro_has_no_text(&name);
            return;
        }

        let PromptState::EditMacros { entries, .. } = &self.prompt else {
            return;
        };
        let taken = entries
            .iter()
            .any(|(n, _, _)| *n == name && old_id.as_deref() != Some(n.as_str()));
        if taken {
            self.warn_macro_name_taken(&name);
            return;
        }
        if self
            .macro_editor_version
            .as_ref()
            .is_some_and(|seen| *seen != dux_core::wire::macros_version(&self.engine.config.macros))
        {
            self.set_warning(
                "The macro list changed since this editor opened (a browser or the command \
                 line changed it), so nothing was saved. Your text is still here: copy what \
                 you need, then close the macro editor and open it again to see the change.",
            );
            return;
        }

        let mut candidate = self.engine.config.clone();
        // If renaming, drop the old entry so the rename does not duplicate it.
        if let Some(ref old_name) = old_id
            && *old_name != name
        {
            candidate.macros.entries.shift_remove(old_name);
        }
        candidate.macros.entries.insert(
            name.clone(),
            crate::config::MacroEntry {
                text: text.clone(),
                surface,
            },
        );
        let subject = dux_core::status_text!["macro ", q(name.clone())];
        let saved = self.save_macros(candidate, subject);
        if let WaitedSave::InTheWay(refusal) = &saved {
            self.set_error(self.engine.terminal_refusal(refusal));
            return;
        }

        if self.macro_text_engaged() {
            self.input_target = InputTarget::None;
        }
        let PromptState::EditMacros {
            entries, editing, ..
        } = &mut self.prompt
        else {
            return;
        };
        *editing = None;
        if let Some(old_name) = old_id {
            if let Some(existing) = entries.iter_mut().find(|(n, _, _)| *n == old_name) {
                existing.0.clone_from(&name);
                existing.1 = text;
                existing.2 = surface;
            } else {
                entries.push((name.clone(), text, surface));
            }
        } else {
            entries.push((name.clone(), text, surface));
        }
        entries.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
        // This save moved the list on; the editor's next one is based on it.
        self.macro_editor_version =
            Some(dux_core::wire::macros_version(&self.engine.config.macros));

        match saved {
            WaitedSave::Saved => {
                self.set_info(dux_core::status_text!["Macro ", q(&name), " saved."]);
            }
            WaitedSave::NotSaved(err) => self.set_error(dux_core::status_text![
                "Macro ",
                q(&name),
                format!(" is active this session, but saving to config failed: {err}")
            ]),
            WaitedSave::StillWriting(busy) => {
                self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
            }
            WaitedSave::InTheWay(_) => {}
        }
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
    }

    /// Refuse a macro save that has no body, naming the macro.
    fn warn_macro_has_no_text(&mut self, name: &str) {
        self.set_warning(dux_core::status_text![
            "Macro ",
            q(name),
            " has no text yet, so nothing was saved."
        ]);
    }

    /// Refuse a macro save whose name another macro already uses.
    fn warn_macro_name_taken(&mut self, name: &str) {
        self.set_warning(dux_core::status_text![
            "Name ",
            q(name),
            " is already in use. Choose another."
        ]);
    }

    /// Save `candidate`, whose macros the editor changed, unless a macro save
    /// still being written is in the way, even of a list memory already holds.
    /// Memory takes the macros unless the save is refused or still being written.
    fn save_macros(
        &mut self,
        candidate: crate::config::Config,
        subject: dux_core::status_text::StatusText,
    ) -> WaitedSave {
        let macros = candidate.macros.clone();
        let saved = match self
            .engine
            .change_in_the_way(|config| config.macros.clone_from(&macros))
        {
            Some(refusal) => WaitedSave::InTheWay(refusal),
            None => self.engine.save_config_waited(candidate, subject),
        };
        if matches!(saved, WaitedSave::Saved | WaitedSave::NotSaved(_)) {
            self.engine.config.macros = macros;
        }
        saved
    }

    fn handle_confirm_delete_macro_key(&mut self, key: KeyEvent) -> bool {
        let action = self.bindings.lookup(&key, BindingScope::Dialog);
        let is_space = key.code == KeyCode::Char(' ');
        let activate = matches!(action, Some(Action::Confirm)) || is_space;

        let answer = {
            let PromptState::EditMacros { pending_delete, .. } = &mut self.prompt else {
                return false;
            };
            let Some(pending) = pending_delete else {
                return false;
            };

            if matches!(action, Some(Action::CloseOverlay)) {
                *pending_delete = None;
                return false;
            }
            if matches!(action, Some(Action::ToggleSelection)) {
                pending.focus = pending.focus.toggled();
                return false;
            }
            if !activate {
                return false;
            }
            pending.focus.answer()
        };

        self.resolve_confirm_delete_macro(answer);
        false
    }

    pub(super) fn resolve_confirm_delete_macro(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::EditMacros { pending_delete, .. } = &mut self.prompt else {
            return false;
        };
        let Some(pending) = pending_delete.take() else {
            return false;
        };

        if answer == ConfirmAnswer::Cancel {
            return false;
        }

        let name = pending.name;
        let mut candidate = self.engine.config.clone();
        candidate.macros.entries.shift_remove(&name);
        let subject = dux_core::status_text!["macro ", q(name.clone())];
        let saved = self.save_macros(candidate, subject);
        if let WaitedSave::InTheWay(refusal) = &saved {
            self.set_error(self.engine.terminal_refusal(refusal));
            return false;
        }

        let PromptState::EditMacros {
            entries, selected, ..
        } = &mut self.prompt
        else {
            return false;
        };
        entries.retain(|(n, _, _)| n != &name);
        if *selected > 0 && *selected >= entries.len() {
            *selected = entries.len().saturating_sub(1);
        }
        self.macro_editor_version =
            Some(dux_core::wire::macros_version(&self.engine.config.macros));

        match saved {
            WaitedSave::Saved => {
                self.set_info(dux_core::status_text!["Macro ", q(&name), " deleted."]);
            }
            WaitedSave::NotSaved(err) => self.set_error(dux_core::status_text![
                "Macro ",
                q(&name),
                format!(" is removed for this session, but saving to config failed: {err}")
            ]),
            WaitedSave::StillWriting(busy) => {
                self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
            }
            WaitedSave::InTheWay(_) => {}
        }
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        false
    }

    pub(super) fn overlay_row_at(
        rect: Rect,
        offset: usize,
        items: usize,
        column: u16,
        row: u16,
    ) -> Option<usize> {
        Self::overlay_row_at_sized(rect, offset, items, 1, column, row)
    }

    /// Map a screen row into a list whose offset counts multi-row items.
    fn overlay_row_at_sized(
        rect: Rect,
        offset: usize,
        items: usize,
        rows_per_item: u16,
        column: u16,
        row: u16,
    ) -> Option<usize> {
        // The picker list's own hit test, so the rows a click resolves against
        // are exactly the rows the list drew.
        super::components::PickerListLayout {
            list: rect,
            items,
            offset,
        }
        .item_at(rows_per_item, column, row)
    }

    fn searchable_overlay_target(
        overlay: SearchableOverlay,
        input_target: PromptMouseTarget,
        item_target: fn(usize) -> PromptMouseTarget,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if overlay
            .input
            .is_some_and(|rect| contains_point(rect, column, row))
        {
            Some(input_target)
        } else {
            Self::overlay_row_at(overlay.list, overlay.offset, overlay.items, column, row)
                .map(item_target)
        }
    }

    fn checkbox_before_buttons_target(
        checkbox: Option<OverlayCheckbox>,
        buttons: &[(Rect, PromptMouseTarget)],
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if let Some(checkbox) = checkbox
            && contains_point(checkbox.rect, column, row)
        {
            return Some(PromptMouseTarget::Checkbox(checkbox.id));
        }
        click_target(buttons, column, row)
    }

    fn startup_command_logs_target(
        input: Option<Rect>,
        list: Rect,
        items: usize,
        offset: usize,
        close_button: Rect,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if input.is_some_and(|rect| contains_point(rect, column, row)) {
            return Some(PromptMouseTarget::StartupCommandLogsInput);
        }
        if contains_point(close_button, column, row) {
            return Some(PromptMouseTarget::StartupCommandLogsClose);
        }
        Self::overlay_row_at_sized(list, offset, items, STARTUP_LOG_ROW_HEIGHT, column, row)
            .map(PromptMouseTarget::StartupCommandLogItem)
    }

    fn macro_editor_target(
        name_input: Rect,
        text_input: Rect,
        surface_options: [Rect; 3],
        cancel_button: Rect,
        save_button: Rect,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        click_target(
            &[
                (name_input, PromptMouseTarget::MacroNameInput),
                (text_input, PromptMouseTarget::MacroTextInput),
                (cancel_button, PromptMouseTarget::MacroCancel),
                (save_button, PromptMouseTarget::MacroSave),
            ],
            column,
            row,
        )
        .or_else(|| {
            surface_options
                .iter()
                .position(|rect| contains_point(*rect, column, row))
                .map(PromptMouseTarget::MacroSurfaceOption)
        })
    }

    fn kill_running_target(
        overlay: SearchableOverlay,
        cancel_button: Rect,
        hovered_button: Rect,
        selected_button: Rect,
        visible_button: Rect,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if let Some(target) = Self::searchable_overlay_target(
            overlay,
            PromptMouseTarget::RuntimeKillInput,
            PromptMouseTarget::RuntimeKillItem,
            column,
            row,
        ) {
            return Some(target);
        }
        click_target(
            &[
                (cancel_button, PromptMouseTarget::RuntimeKillCancel),
                (hovered_button, PromptMouseTarget::RuntimeKillHovered),
                (selected_button, PromptMouseTarget::RuntimeKillSelected),
                (visible_button, PromptMouseTarget::RuntimeKillVisible),
            ],
            column,
            row,
        )
    }

    fn name_new_agent_target(
        input: Rect,
        checkboxes: [Option<OverlayCheckbox>; 3],
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        for checkbox in checkboxes.into_iter().flatten() {
            if contains_point(checkbox.rect, column, row) {
                return Some(PromptMouseTarget::Checkbox(checkbox.id));
            }
        }
        contains_point(input, column, row).then_some(PromptMouseTarget::NameNewAgentInput)
    }

    fn pull_request_input_target(
        input: Rect,
        choose_project: Option<Rect>,
        column: u16,
        row: u16,
    ) -> Option<PromptMouseTarget> {
        if choose_project.is_some_and(|button| contains_point(button, column, row)) {
            Some(PromptMouseTarget::PullRequestChooseProject)
        } else {
            contains_point(input, column, row).then_some(PromptMouseTarget::PullRequestInput)
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per published overlay layout, each handing its rects to that layout's hit test"
    )]
    pub(super) fn prompt_mouse_target(&self, column: u16, row: u16) -> Option<PromptMouseTarget> {
        match self.overlay_layout.active {
            OverlayMouseLayout::Command {
                input,
                list,
                items,
                offset,
                ..
            } => Self::searchable_overlay_target(
                SearchableOverlay {
                    input: Some(input),
                    list,
                    items,
                    offset,
                },
                PromptMouseTarget::CommandInput,
                PromptMouseTarget::CommandItem,
                column,
                row,
            ),
            OverlayMouseLayout::BrowseProjects {
                input,
                list,
                items,
                offset,
                chooser,
            } => chooser
                .and_then(|chooser| {
                    Self::searchable_overlay_target(
                        SearchableOverlay {
                            input: chooser.input,
                            list: chooser.list,
                            items: chooser.items,
                            offset: chooser.offset,
                        },
                        PromptMouseTarget::StandaloneChooserInput,
                        PromptMouseTarget::StandaloneChooserItem,
                        column,
                        row,
                    )
                })
                .or_else(|| {
                    Self::searchable_overlay_target(
                        SearchableOverlay {
                            input,
                            list,
                            items,
                            offset,
                        },
                        PromptMouseTarget::BrowseProjectInput,
                        PromptMouseTarget::BrowseProjectItem,
                        column,
                        row,
                    )
                }),
            OverlayMouseLayout::PickEditor {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::PickEditorItem),
            OverlayMouseLayout::PickProjectWorktree {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::PickProjectWorktreeItem),
            OverlayMouseLayout::ManageWorktrees {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ManageWorktreeItem),
            OverlayMouseLayout::ConfirmDeleteWorktree {
                cancel_button,
                delete_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                checkbox,
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmDeleteWorktreeCancel,
                    ),
                    (
                        delete_button,
                        PromptMouseTarget::ConfirmDeleteWorktreeConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::LeftoverFolderActions {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::LeftoverFolderActionItem),
            OverlayMouseLayout::ConfirmDeleteLeftoverFolder {
                cancel_button,
                delete_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                checkbox,
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmDeleteLeftoverFolderCancel,
                    ),
                    (
                        delete_button,
                        PromptMouseTarget::ConfirmDeleteLeftoverFolderConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::PickProject {
                input,
                list,
                items,
                offset,
            } => Self::searchable_overlay_target(
                SearchableOverlay {
                    input,
                    list,
                    items,
                    offset,
                },
                PromptMouseTarget::PickProjectInput,
                PromptMouseTarget::PickProjectItem,
                column,
                row,
            ),
            OverlayMouseLayout::None
            | OverlayMouseLayout::Help
            | OverlayMouseLayout::ResourceMonitor { .. }
            | OverlayMouseLayout::DebugInput { .. } => None,
            OverlayMouseLayout::StartupCommandLogs {
                input,
                list,
                items,
                offset,
                close_button,
                ..
            } => Self::startup_command_logs_target(
                input,
                list,
                items,
                offset,
                close_button,
                column,
                row,
            ),
            OverlayMouseLayout::ConfigureStartupCommand {
                input,
                cancel_button,
                save_button,
            } => click_target(
                &[
                    (input, PromptMouseTarget::StartupCommandInput),
                    (cancel_button, PromptMouseTarget::ConfigureFieldCancel),
                    (save_button, PromptMouseTarget::ConfigureFieldSave),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::EditMacroList {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::MacroListItem),
            OverlayMouseLayout::EditMacros {
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
            } => Self::macro_editor_target(
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
                column,
                row,
            ),
            OverlayMouseLayout::ChangeTheme {
                list,
                items,
                offset,
                ..
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeThemeItem),
            OverlayMouseLayout::ChangeAgentProvider {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeAgentProviderItem),
            OverlayMouseLayout::ChangeDefaultProvider {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeDefaultProviderItem),
            OverlayMouseLayout::ChangeProjectDefaultProvider {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ChangeProjectDefaultProviderItem),
            OverlayMouseLayout::SetTailscaleMode {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::SetTailscaleModeItem),
            OverlayMouseLayout::PullRequests {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::PullRequestItem),
            OverlayMouseLayout::KillRunning {
                input,
                list,
                items,
                offset,
                cancel_button,
                hovered_button,
                selected_button,
                visible_button,
            } => Self::kill_running_target(
                SearchableOverlay {
                    input,
                    list,
                    items,
                    offset,
                },
                cancel_button,
                hovered_button,
                selected_button,
                visible_button,
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmKillRunning {
                cancel_button,
                kill_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmKillCancel),
                    (kill_button, PromptMouseTarget::ConfirmKillConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDeleteAgent {
                cancel_button,
                delete_button,
                checkbox,
                branch_checkbox,
                other_branches_checkbox,
            } => {
                for branch_box in [branch_checkbox, other_branches_checkbox]
                    .into_iter()
                    .flatten()
                {
                    if contains_point(branch_box.rect, column, row) {
                        return Some(PromptMouseTarget::Checkbox(branch_box.id));
                    }
                }
                Self::checkbox_before_buttons_target(
                    checkbox,
                    &[
                        (cancel_button, PromptMouseTarget::ConfirmDeleteCancel),
                        (delete_button, PromptMouseTarget::ConfirmDeleteConfirm),
                    ],
                    column,
                    row,
                )
            }
            OverlayMouseLayout::ConfirmDeleteTerminal {
                cancel_button,
                delete_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmDeleteTerminalCancel,
                    ),
                    (
                        delete_button,
                        PromptMouseTarget::ConfirmDeleteTerminalConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmCloseTab {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmCloseTabCancel),
                    (confirm_button, PromptMouseTarget::ConfirmCloseTabConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmStopTab {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmStopTabCancel),
                    (confirm_button, PromptMouseTarget::ConfirmStopTabConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmRecreateWorkingCopy {
                cancel_button,
                confirm_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                checkbox,
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmRecreateWorkingCopyCancel,
                    ),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmRecreateWorkingCopyConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ProjectActions {
                list,
                items,
                offset,
            } => Self::overlay_row_at(list, offset, items, column, row)
                .map(PromptMouseTarget::ProjectActionItem),
            OverlayMouseLayout::ChangeBaseBranch {
                input,
                list,
                items,
                offset,
            } => Self::searchable_overlay_target(
                SearchableOverlay {
                    input,
                    list,
                    items,
                    offset,
                },
                PromptMouseTarget::ChangeBaseBranchInput,
                PromptMouseTarget::ChangeBaseBranchItem,
                column,
                row,
            ),
            OverlayMouseLayout::ProjectInfo { close_button } => click_target(
                &[(close_button, PromptMouseTarget::ProjectInfoClose)],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmChangeBaseBranch {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmChangeBaseBranchCancel,
                    ),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmChangeBaseBranchConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmCheckoutDefaultBranch {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmCheckoutDefaultBranchCancel,
                    ),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmCheckoutDefaultBranchConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDeleteProject {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDeleteProjectCancel),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmDeleteProjectConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmRemoveProject {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmRemoveProjectCancel),
                    (
                        confirm_button,
                        PromptMouseTarget::ConfirmRemoveProjectConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDetachAgent {
                cancel_button,
                confirm_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDetachAgentCancel),
                    (confirm_button, PromptMouseTarget::ConfirmDetachAgentConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDeleteMacro {
                cancel_button,
                delete_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDeleteMacroCancel),
                    (delete_button, PromptMouseTarget::ConfirmDeleteMacroConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmQuit {
                cancel_button,
                quit_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmQuitCancel),
                    (quit_button, PromptMouseTarget::ConfirmQuitConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmDiscardFile {
                cancel_button,
                discard_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmDiscardCancel),
                    (discard_button, PromptMouseTarget::ConfirmDiscardConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmCreateInitialCommit {
                cancel_button,
                create_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmCreateInitialCommitCancel,
                    ),
                    (
                        create_button,
                        PromptMouseTarget::ConfirmCreateInitialCommitConfirm,
                    ),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmInitRepo {
                cancel_button,
                init_button,
            } => click_target(
                &[
                    (cancel_button, PromptMouseTarget::ConfirmInitRepoCancel),
                    (init_button, PromptMouseTarget::ConfirmInitRepoConfirm),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfirmNonDefaultBranch {
                cancel_button,
                add_button,
                checkbox,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmNonDefaultBranchCancel,
                    ),
                    (add_button, PromptMouseTarget::ConfirmNonDefaultBranchAdd),
                ],
                column,
                row,
            )
            .or_else(|| {
                checkbox
                    .filter(|checkbox| contains_point(checkbox.rect, column, row))
                    .map(|checkbox| PromptMouseTarget::Checkbox(checkbox.id))
            }),
            OverlayMouseLayout::ConfirmUseExistingBranch {
                cancel_button,
                use_button,
            } => click_target(
                &[
                    (
                        cancel_button,
                        PromptMouseTarget::ConfirmUseExistingBranchCancel,
                    ),
                    (use_button, PromptMouseTarget::ConfirmUseExistingBranchUse),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::ConfigReloadFailed {
                close_button,
                apply_button,
                checkbox,
            } => Self::checkbox_before_buttons_target(
                Some(checkbox),
                &[
                    (close_button, PromptMouseTarget::ConfigReloadFailedClose),
                    (apply_button, PromptMouseTarget::ConfigReloadFailedApply),
                ],
                column,
                row,
            ),
            OverlayMouseLayout::AddProjectFailed { ok_button } => click_target(
                &[(ok_button, PromptMouseTarget::AddProjectFailedOk)],
                column,
                row,
            ),
            OverlayMouseLayout::AgentInfo { close_button } => click_target(
                &[(close_button, PromptMouseTarget::AgentInfoClose)],
                column,
                row,
            ),
            OverlayMouseLayout::FirstLoad {
                primary_button,
                secondary_button,
                link,
            } => click_target(
                &[
                    (primary_button, PromptMouseTarget::FirstLoadPrimary),
                    (secondary_button, PromptMouseTarget::FirstLoadSecondary),
                ],
                column,
                row,
            )
            .or_else(|| {
                link.filter(|link| contains_point(*link, column, row))
                    .map(|_| PromptMouseTarget::FirstLoadLink)
            }),
            OverlayMouseLayout::PullRequestInput {
                input,
                choose_project,
            } => Self::pull_request_input_target(input, choose_project, column, row),
            OverlayMouseLayout::AttachPullRequestInput { input } => {
                contains_point(input, column, row)
                    .then_some(PromptMouseTarget::AttachPullRequestInput)
            }
            OverlayMouseLayout::NameStandaloneAgent {
                input,
                checkbox,
                use_existing,
            } => {
                if let Some(checkbox) = checkbox
                    && contains_point(checkbox.rect, column, row)
                {
                    Some(PromptMouseTarget::Checkbox(checkbox.id))
                } else if use_existing.is_some_and(|button| contains_point(button, column, row)) {
                    Some(PromptMouseTarget::NameStandaloneAgentUseExisting)
                } else {
                    contains_point(input, column, row)
                        .then_some(PromptMouseTarget::NameStandaloneAgentInput)
                }
            }
            OverlayMouseLayout::RenameSession { input, checkbox } => {
                Self::checkbox_before_buttons_target(
                    checkbox,
                    &[(input, PromptMouseTarget::RenameInput)],
                    column,
                    row,
                )
            }
            OverlayMouseLayout::NameNewAgent {
                input,
                checkbox,
                copy_checkbox,
                review_copy_checkbox,
            } => Self::name_new_agent_target(
                input,
                [checkbox, copy_checkbox, review_copy_checkbox],
                column,
                row,
            ),
            OverlayMouseLayout::CloneProject {
                address,
                destination,
                agent_name,
                checkbox,
                review_copy_checkbox,
                choose_existing,
            } => {
                for checkbox in [checkbox, review_copy_checkbox].into_iter().flatten() {
                    if contains_point(checkbox.rect, column, row) {
                        return Some(PromptMouseTarget::Checkbox(checkbox.id));
                    }
                }
                let mut targets = Vec::new();
                if let Some(address) = address {
                    targets.push((address, PromptMouseTarget::CloneAddressInput));
                }
                targets.push((destination, PromptMouseTarget::CloneDestinationInput));
                targets.push((agent_name, PromptMouseTarget::CloneAgentNameInput));
                if let Some(button) = choose_existing {
                    targets.push((button, PromptMouseTarget::CloneChooseExisting));
                }
                click_target(&targets, column, row)
            }
        }
    }

    fn fullscreen_mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        self.mouse_layout
            .focused_term
            .filter(|rect| contains_point(*rect, column, row))
            .map(|_| MouseTarget::Center)
    }

    fn left_list_mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        if !contains_point(self.mouse_layout.left_list, column, row) {
            return None;
        }
        if self.left_items().is_empty() {
            return Some(MouseTarget::LeftPane);
        }

        let relative_row = usize::from(row.saturating_sub(self.mouse_layout.left_list.y));
        let Some(&index) = self.mouse_layout.left_row_to_item.get(relative_row) else {
            return Some(MouseTarget::LeftPane);
        };
        if index >= self.left_items().len() || !self.is_selectable_left_item(index) {
            return Some(MouseTarget::LeftPane);
        }
        Some(MouseTarget::LeftRow(index))
    }

    /// The changes row drawn at `row` inside `area`: a scrolled list draws only a
    /// window of its rows, so the offset from the area's top is the window's, not
    /// the list's first rows.
    fn changes_row_at(&self, section: RightSection, area: Rect, row: u16) -> Option<usize> {
        let rows = self.changes_row_count(section);
        let start = match section {
            RightSection::Staged => self.staged_window_start,
            _ => self.unstaged_window_start,
        };
        let index = start.saturating_add(usize::from(row.saturating_sub(area.y)));
        (index < rows).then_some(index)
    }

    fn files_mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        if let Some(area) = self.mouse_layout.files_search
            && contains_point(area, column, row)
        {
            return Some(MouseTarget::FilesSearch);
        }
        if let Some(area) = self.mouse_layout.unstaged_list
            && contains_point(area, column, row)
        {
            let file_index = self.changes_row_at(RightSection::Unstaged, area, row);
            return Some(MouseTarget::UnstagedFile(file_index));
        }
        if let Some(area) = self.mouse_layout.staged_list
            && contains_point(area, column, row)
        {
            let file_index = self.changes_row_at(RightSection::Staged, area, row);
            return Some(MouseTarget::StagedFile(file_index));
        }
        if let Some(area) = self.mouse_layout.commit_area
            && contains_point(area, column, row)
        {
            let target = if self
                .mouse_layout
                .commit_text_area
                .is_some_and(|text_area| contains_point(text_area, column, row))
            {
                MouseTarget::CommitText
            } else {
                MouseTarget::CommitChrome
            };
            return Some(target);
        }
        contains_point(self.mouse_layout.right, column, row).then_some(MouseTarget::FilesPane)
    }

    pub(super) fn mouse_target(&self, column: u16, row: u16) -> Option<MouseTarget> {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            return self.fullscreen_mouse_target(column, row);
        }

        if let Some(target) = self.left_list_mouse_target(column, row) {
            return Some(target);
        }
        if contains_point(self.mouse_layout.left, column, row) {
            return Some(MouseTarget::LeftPane);
        }
        if let Some(target) = self.files_mouse_target(column, row) {
            return Some(target);
        }
        contains_point(self.mouse_layout.center, column, row).then_some(MouseTarget::Center)
    }

    pub(super) fn resize_drag_at_mouse(&self, column: u16, row: u16) -> Option<DraggedDivider> {
        let body = self.mouse_layout.body;
        if !contains_point(body, column, row) {
            return None;
        }

        let left_edge = self.mouse_layout.left.x + self.mouse_layout.left.width.saturating_sub(1);
        let center_left = self.mouse_layout.center.x;
        let center_right =
            self.mouse_layout.center.x + self.mouse_layout.center.width.saturating_sub(1);
        let right_left = self.mouse_layout.right.x;

        if !self.panes.left_collapsed && (column == left_edge || column == center_left) {
            return Some(DraggedDivider::Left);
        }

        if !self.panes.right_hidden && (column == center_right || column == right_left) {
            return Some(DraggedDivider::Right);
        }

        // The divider between an agent and its terminal dock.
        if self
            .mouse_layout
            .dock_divider
            .is_some_and(|divider| contains_point(divider, column, row))
        {
            return Some(DraggedDivider::Dock);
        }

        // Horizontal dividers inside the right pane: each hit zone extends a row
        // outward to cover its block's border, so it is at least three rows tall.

        // Between Unstaged and Staged.
        if let (Some(unstaged), Some(staged)) = (
            self.mouse_layout.unstaged_list,
            self.mouse_layout.staged_list,
        ) {
            let right = self.mouse_layout.right;
            let hit_top = unstaged.y + unstaged.height; // first row after unstaged content (border)
            let hit_bottom = staged.y.saturating_sub(1); // last row before staged content (border)
            if row >= hit_top
                && row <= hit_bottom
                && column >= right.x
                && column < right.x + right.width
            {
                return Some(DraggedDivider::Staged);
            }
        }

        // Between Staged Changes and Commit Message.
        // staged_list is an inner rect; commit_area is an outer rect (includes border).
        if let (Some(staged), Some(commit)) =
            (self.mouse_layout.staged_list, self.mouse_layout.commit_area)
        {
            let right = self.mouse_layout.right;
            let hit_top = staged.y + staged.height; // first row after staged content (border)
            let hit_bottom = commit.y; // top border row of commit block
            if row >= hit_top
                && row <= hit_bottom
                && column >= right.x
                && column < right.x + right.width
            {
                return Some(DraggedDivider::Commit);
            }
        }

        None
    }

    fn visible_browser_entries(&self) -> Vec<BrowserEntry> {
        if let PromptState::BrowseProjects {
            entries, filter, ..
        } = &self.prompt
        {
            if filter.is_empty() {
                entries.clone()
            } else {
                let needle = filter.text.to_lowercase();
                entries
                    .iter()
                    .filter(|entry| entry.label.to_lowercase().contains(&needle))
                    .cloned()
                    .collect()
            }
        } else {
            Vec::new()
        }
    }

    fn set_browser_selection(&mut self, index: usize) {
        let count = self.visible_browser_entries().len();
        if count == 0 {
            return;
        }
        if let PromptState::BrowseProjects { selected, .. } = &mut self.prompt {
            *selected = index.min(count.saturating_sub(1));
        }
    }

    pub(super) fn set_browser_input_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::BrowseProjects {
            input: Some(input_area),
            ..
        } = self.overlay_layout.active
        else {
            return;
        };
        // A click into the explorer's field is where the keys go next.
        self.focus_standalone_picker(PickerHalf::Explorer);
        if let PromptState::BrowseProjects {
            filter,
            searching,
            editing_path,
            path_input,
            ..
        } = &mut self.prompt
        {
            if *editing_path {
                path_input.cursor = cursor_from_single_line_click(
                    &path_input.text,
                    path_input.cursor,
                    input_area,
                    4,
                    column,
                );
            } else {
                filter.cursor = cursor_from_single_line_click(
                    &filter.text,
                    filter.cursor,
                    input_area,
                    2,
                    column,
                );
                *searching = true;
            }
        }
    }

    fn open_selected_browser_entry(&mut self) {
        let visible = self.visible_browser_entries();
        let mut browse_to: Option<PathBuf> = None;
        if let PromptState::BrowseProjects {
            current_dir,
            entries,
            loading,
            selected,
            filter,
            ..
        } = &mut self.prompt
            && let Some(entry) = visible.get(*selected)
        {
            let new_dir = entry.path.clone();
            current_dir.clone_from(&new_dir);
            entries.clear();
            *loading = true;
            *selected = 0;
            filter.clear();
            browse_to = Some(new_dir);
        }
        if let Some(dir) = browse_to {
            self.engine.spawn_browser_entries(&dir);
        }
    }

    /// The wheel over a project chooser's rows or the folder explorer's moves
    /// that list's cursor; `None` when the notch is over neither list.
    pub(super) fn handle_project_lists_wheel(&mut self, mouse: MouseEvent) -> Option<bool> {
        let direction = match mouse.kind {
            MouseEventKind::ScrollDown => ScrollDirection::Down,
            MouseEventKind::ScrollUp => ScrollDirection::Up,
            _ => return None,
        };
        let over = |list: Rect| contains_point(list, mouse.column, mouse.row);
        let notch = wheel_lines::<usize>();
        match (self.overlay_layout.active, &mut self.prompt) {
            (
                OverlayMouseLayout::PickProject {
                    list: rows, items, ..
                },
                PromptState::PickProject { list, .. },
            ) if over(rows) => {
                for _ in 0..notch {
                    match direction {
                        ScrollDirection::Down => list.move_down(items),
                        ScrollDirection::Up => list.move_up(),
                    }
                }
            }
            (
                OverlayMouseLayout::BrowseProjects {
                    list: explorer_rows,
                    chooser,
                    ..
                },
                PromptState::BrowseProjects {
                    project_chooser,
                    editing_path,
                    ..
                },
            ) => {
                if chooser.is_some_and(|chooser| over(chooser.list)) {
                    project_chooser.focused = true;
                    project_chooser.scroll_cursor(direction, notch);
                } else if over(explorer_rows) {
                    if !*editing_path {
                        project_chooser.focused = false;
                        self.scroll_browser_selection(direction, notch);
                    }
                } else {
                    return None;
                }
            }
            _ => return None,
        }
        Some(false)
    }

    /// Move the explorer's cursor `rows` rows, never past either end of the
    /// entries the filter leaves.
    fn scroll_browser_selection(&mut self, direction: ScrollDirection, rows: usize) {
        let last = self.visible_browser_entries().len().saturating_sub(1);
        if let PromptState::BrowseProjects { selected, .. } = &mut self.prompt {
            *selected = match direction {
                ScrollDirection::Down => (*selected + rows).min(last),
                ScrollDirection::Up => selected.saturating_sub(rows).min(last),
            };
        }
    }

    fn path_editor_completion_candidates(input: &str) -> Vec<String> {
        let input_path = PathBuf::from(input);
        let (search_dir, prefix) = if input_path.is_dir() && input.ends_with('/') {
            (input_path, String::new())
        } else {
            let parent = input_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("/"));
            let file_name = input_path
                .file_name()
                .map_or_default(|f| f.to_string_lossy().to_string());
            (parent.to_path_buf(), file_name)
        };

        let Ok(read) = std::fs::read_dir(search_dir.clone()) else {
            return Vec::new();
        };
        let prefix_lower = prefix.to_lowercase();
        let mut candidates: Vec<String> = read
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path().is_dir())
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                !name.starts_with('.') && name.starts_with(&prefix_lower)
            })
            .map(|entry| {
                let mut full = search_dir
                    .join(entry.file_name())
                    .to_string_lossy()
                    .to_string();
                full.push('/');
                full
            })
            .collect();
        candidates.sort();
        candidates
    }

    /// The typed path changed: the candidates shown are for the old one, so
    /// they go, and the new ones are looked up.
    pub(super) fn refresh_path_editor_completions(&mut self) {
        if let PromptState::BrowseProjects {
            editing_path: true,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        {
            tab_completions.clear();
            *tab_index = 0;
        }
        self.ask_for_path_completions(CompletionAnswer::List);
    }

    /// Look up the completions for the typed path on a worker, since this runs
    /// on every keystroke; an ask already out for the same path takes on a Tab.
    fn ask_for_path_completions(&mut self, on_answer: CompletionAnswer) {
        let input = match &self.prompt {
            PromptState::BrowseProjects {
                editing_path: true,
                path_input,
                ..
            } => path_input.text.clone(),
            _ => return,
        };
        if let Some(ask) = &mut self.path_completion.ask
            && ask.input == input
        {
            if on_answer == CompletionAnswer::ApplyFirst {
                ask.on_answer = CompletionAnswer::ApplyFirst;
            }
            return;
        }
        let id = self.path_completion.next;
        self.path_completion.next += 1;
        self.path_completion.ask = Some(crate::app::PathCompletionAsk {
            id,
            input: input.clone(),
            on_answer,
        });
        self.spawn_quiet_ui_job(
            move || Self::path_editor_completion_candidates(&input),
            move |app: &mut App, candidates: Option<Vec<String>>| match candidates {
                Some(candidates) => app.land_path_completions(id, candidates),
                // A lookup that stopped answers nothing; the next ask must not
                // wait on it.
                None => {
                    app.path_completion.ask.take_if(|ask| ask.id == id);
                }
            },
        );
    }

    /// Show the candidates a lookup found, if they are still for the newest
    /// ask and the path it was asked about.
    fn land_path_completions(&mut self, id: u64, candidates: Vec<String>) {
        let Some(ask) = self.path_completion.ask.take_if(|ask| ask.id == id) else {
            return;
        };
        let PromptState::BrowseProjects {
            editing_path: true,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        if path_input.text != ask.input {
            return;
        }
        *tab_completions = candidates;
        *tab_index = 0;
        if ask.on_answer == CompletionAnswer::ApplyFirst
            && let Some(first) = tab_completions.first().cloned()
        {
            path_input.set_text(first);
            self.refresh_path_editor_completions();
        }
    }

    /// Add the folder the browser chose; what it is comes from a worker, and
    /// the browser stays open until the answer lands.
    fn add_project_from_browser_path(&mut self, path: &str) {
        let shown = path.trim().to_string();
        // One check at a time per browser: a second confirm while one is out
        // would race it to the add.
        if self.browser_add.checking.is_some() {
            self.set_info(format!(
                "dux is still checking a folder for this browser; \"{shown}\" was not checked. \
                 Confirm it again once the check ends."
            ));
            return;
        }
        let instance = self.browser_add.instance;
        let id = self.browser_add.next;
        self.browser_add.next += 1;
        self.browser_add.checking = Some(id);
        self.spawn_add_path_probe(path, move |app: &mut App, probe| {
            // The answer belongs to the browser that asked and is still open;
            // one the user has closed or replaced since gets nothing.
            let asked = app.browser_add.checking == Some(id);
            if asked {
                app.browser_add.checking = None;
            }
            let Some(probe) = probe else { return };
            let still_open = matches!(
                app.prompt,
                PromptState::BrowseProjects {
                    purpose: BrowsePurpose::AddProject,
                    ..
                }
            );
            if !asked || app.browser_add.instance != instance || !still_open {
                return;
            }
            let return_prompt = app.prompt.clone();
            app.continue_browser_add(probe, return_prompt);
        });
    }

    fn continue_browser_add(&mut self, probe: AddPathProbe, return_prompt: PromptState) {
        match probe {
            // A plain folder gets the adopt-a-folder prompt; anything else
            // keeps the failure modal with the original add error.
            AddPathProbe::Initable {
                path,
                gitignore_candidates,
                ..
            } => {
                self.prompt = PromptState::ConfirmInitRepo {
                    path: path.to_string_lossy().to_string(),
                    name: String::new(),
                    candidates: gitignore_candidates,
                    focus: ConfirmFocus::Cancel,
                    return_prompt: Box::new(return_prompt),
                };
            }
            AddPathProbe::Refused(message) => {
                self.open_add_project_failed_modal(message, return_prompt);
            }
            AddPathProbe::Repository(repository) => {
                self.prompt = PromptState::None;
                if let Err(error) = self.add_probed_project(repository, String::new()) {
                    self.open_add_project_failed_modal(format!("{error:#}").into(), return_prompt);
                }
            }
        }
    }

    fn open_add_project_failed_modal(
        &mut self,
        message: dux_core::status_text::StatusText,
        return_prompt: PromptState,
    ) {
        self.prompt = PromptState::AddProjectFailed {
            message,
            return_prompt: Box::new(return_prompt),
            scroll: 0,
        };
    }

    /// Apply `key` to the open error dialog's message scroll, reporting whether
    /// it was a scroll key; the vocabulary is the Help scope's.
    pub(crate) fn scroll_error_dialog_for(&mut self, key: &KeyEvent) -> bool {
        // The dialog's own keys win: a key bound to one of its actions keeps
        // that meaning, and the conflict check reports one bound both ways.
        if self.bindings.lookup(key, BindingScope::Dialog).is_some() {
            return false;
        }
        let Some(action) = self.bindings.lookup(key, BindingScope::Help) else {
            return false;
        };
        let page = i32::from(self.last_error_dialog_height.max(1));
        match action {
            Action::MoveDown => self.scroll_error_dialog(1),
            Action::MoveUp => self.scroll_error_dialog(-1),
            Action::ScrollPageDown => self.scroll_error_dialog(page),
            Action::ScrollPageUp => self.scroll_error_dialog(-page),
            Action::ScrollToBottom => self.scroll_error_dialog(i32::from(u16::MAX)),
            Action::ScrollToTop => self.scroll_error_dialog(-i32::from(u16::MAX)),
            _ => return false,
        }
        true
    }

    /// Scroll the open error dialog's message by `delta` rows, clamped to the
    /// extent the renderer last recorded.
    pub(crate) fn scroll_error_dialog(&mut self, delta: i32) {
        let max = self
            .last_error_dialog_lines
            .saturating_sub(self.last_error_dialog_height.max(1));
        let (PromptState::ConfigReloadFailed { scroll, .. }
        | PromptState::AddProjectFailed { scroll, .. }) = &mut self.prompt
        else {
            return;
        };
        let next = if delta >= 0 {
            scroll.saturating_add(u32_to_u16_wrapping(delta.unsigned_abs()))
        } else {
            scroll.saturating_sub(u32_to_u16_wrapping(delta.unsigned_abs()))
        };
        *scroll = next.min(max);
    }

    pub(super) fn resolve_add_project_failed(&mut self) -> bool {
        let return_prompt = match std::mem::replace(&mut self.prompt, PromptState::None) {
            PromptState::AddProjectFailed { return_prompt, .. } => *return_prompt,
            other => {
                self.prompt = other;
                return false;
            }
        };
        self.prompt = return_prompt;
        false
    }

    pub(super) fn resolve_confirm_delete_agent(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, delete_worktree, branch_answers, folder_answer) = match &self.prompt {
            PromptState::ConfirmDeleteAgent {
                session_id,
                delete_worktree,
                delete_branch,
                delete_other_branches,
                offer,
                target,
                ..
            } => (
                session_id.clone(),
                *delete_worktree,
                target.branch_answers(
                    if *delete_worktree {
                        dux_core::engine::WorktreeOnDelete::Remove
                    } else {
                        dux_core::engine::WorktreeOnDelete::Keep
                    },
                    offer,
                    *delete_branch,
                    *delete_other_branches,
                ),
                target.folder_answer(),
            ),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Confirm {
            // Git work runs on a worker so the UI stays responsive; errors
            // arrive as `WorkerEvent::WorktreeRemoveCompleted`.
            let refused = self.guarded_by(&asked, |app| {
                app.begin_delete_session_with_folder(
                    &session_id,
                    if delete_worktree {
                        dux_core::engine::WorktreeOnDelete::Remove
                    } else {
                        dux_core::engine::WorktreeOnDelete::Keep
                    },
                    branch_answers,
                    folder_answer,
                )
            });
            if let Some(refused) = refused {
                self.reopen_naming_attached(asked, refused);
            }
        }
        false
    }

    pub(super) fn resolve_confirm_delete_terminal(&mut self, answer: ConfirmAnswer) -> bool {
        let (terminal_id, whole_row) = match &self.prompt {
            PromptState::ConfirmDeleteTerminal {
                terminal_id,
                whole_row,
                ..
            } => (terminal_id.clone(), whole_row.clone()),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Confirm
            && let Some(refused) = self.guarded_by(&asked, |app| match &whole_row {
                Some(row) => app.do_delete_terminal_row(&row.row_id),
                None => app.do_delete_terminal(&terminal_id),
            })
        {
            self.reopen_naming_attached(asked, refused);
        }
        false
    }

    /// Answer the detach confirmation: the engine asks every live tab to shut
    /// down and the row goes Detached at once, retired by the reaper's outcome.
    pub(super) fn resolve_confirm_detach_agent(&mut self, answer: ConfirmAnswer) -> bool {
        let session_id = match &self.prompt {
            PromptState::ConfirmDetachAgent { session_id, .. } => session_id.clone(),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel || self.refuse_row_change_of(&session_id) {
            return false;
        }
        if let Err(in_the_way) = self
            .engine
            .check_admission(&self.engine.agent_admission(&session_id))
        {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return false;
        }
        let scope = self.engine.agent_scope(&session_id);
        let reservation = match self.guarded_by(&asked, |app| app.engine.reserve_destruction(scope))
        {
            Ok(reservation) => reservation,
            Err(refused) => {
                self.reopen_naming_attached(asked, refused);
                return false;
            }
        };
        let Some(detach) = self.row_begin_detach(&session_id) else {
            return false;
        };
        match detach {
            // The row went between opening the dialog and answering it.
            dux_core::engine::DetachSessionOutcome::UnknownSession => {
                self.set_warning("That agent is gone, so there was nothing to detach.");
            }
            // It stopped on its own while the dialog was up. Loud: the row looks
            // the same either way.
            dux_core::engine::DetachSessionOutcome::NotRunning { label } => {
                self.set_warning(dux_core::engine::detach_not_running_message(&label));
            }
            dux_core::engine::DetachSessionOutcome::Started { key, busy, .. } => {
                // The agent shuts down after this returns; nobody attaches to
                // it until the stop's final lands.
                reservation.until_final(&key);
                self.status.set(
                    std::time::Instant::now(),
                    Some(key),
                    dux_core::statusline::StatusTone::Busy,
                    busy,
                );
                self.rebuild_left_items();
            }
        }
        false
    }

    /// Put the agent's working copy back where it was; a ticked restart reserves
    /// its tabs through the attachment guard like any stop.
    pub(super) fn resolve_confirm_recreate_working_copy(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, restart_tabs) = match &self.prompt {
            PromptState::ConfirmRecreateWorkingCopy {
                session_id,
                restart_offer,
                restart_tabs,
                ..
            } => (
                session_id.clone(),
                *restart_tabs && !restart_offer.is_empty(),
            ),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel || self.refuse_row_change_of(&session_id) {
            return false;
        }
        let reservation = if restart_tabs {
            let scope = self.engine.recreate_restart_scope(&session_id);
            match self.guarded_by(&asked, |app| app.engine.reserve_destruction(scope)) {
                Ok(reservation) => Some(reservation),
                Err(refused) => {
                    self.reopen_naming_attached(asked, refused);
                    return false;
                }
            }
        } else {
            None
        };
        let Some(begun) = self.row_begin_recreate(
            &session_id,
            if restart_tabs {
                dux_core::engine::TabsAfterRecreate::Restart
            } else {
                dux_core::engine::TabsAfterRecreate::Leave
            },
        ) else {
            return false;
        };
        match begun {
            Ok(reaction) => {
                // The tabs stop only once the checkout lands, under the same
                // key, so nobody attaches to them until its final.
                if let (Some(reservation), dux_core::engine::EventReaction::Status(status)) =
                    (reservation, &reaction)
                    && let Some(key) = &status.key
                {
                    reservation.until_final(key);
                }
                self.apply_reaction(reaction);
            }
            Err(err) => self.set_error(format!("{err:#}")),
        }
        false
    }

    /// Answer the checkout confirmation against the project as it is now;
    /// cancelling says so, since a silent close reads as a checkout that did nothing.
    pub(super) fn resolve_confirm_checkout_default_branch(
        &mut self,
        answer: ConfirmAnswer,
    ) -> bool {
        let (project_id, project_name, return_to) = match &self.prompt {
            PromptState::ConfirmCheckoutDefaultBranch {
                project_id,
                project_name,
                return_to,
                ..
            } => (project_id.clone(), project_name.clone(), return_to.clone()),
            _ => return false,
        };
        self.prompt = PromptState::None;
        let project = self
            .engine
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned();
        if answer == ConfirmAnswer::Cancel {
            match &project {
                Some(project) => {
                    self.set_info(dux_core::engine::checkout_default_branch_cancelled_message(
                        &project.name,
                        project.leading_branch.as_deref(),
                    ));
                }
                None => self.set_info(
                    dux_core::engine::checkout_default_branch_cancelled_project_gone_message(
                        &project_name,
                    ),
                ),
            }
            self.return_to_project_actions(return_to);
            return false;
        }
        let Some(project) = project else {
            self.set_warning(
                dux_core::engine::checkout_default_branch_project_gone_message(&project_name),
            );
            return false;
        };
        self.dispatch_checkout_project_default_branch(project);
        false
    }

    /// Answer the delete-project confirmation against the project as it is now;
    /// cancelling deletes nothing and says so.
    pub(crate) fn resolve_confirm_delete_project(&mut self, answer: ConfirmAnswer) -> bool {
        let (project_id, project_name, painted, return_to) = match &self.prompt {
            PromptState::ConfirmDeleteProject {
                project_id,
                project_name,
                agent_count,
                return_to,
                ..
            } => (
                project_id.clone(),
                project_name.clone(),
                *agent_count,
                return_to.clone(),
            ),
            _ => return false,
        };
        if answer == ConfirmAnswer::Confirm
            && self.ask_again_if_project_grew(
                &project_id,
                &project_name,
                painted,
                dux_core::project_prose::ProjectGoneVerb::Delete,
            )
        {
            return false;
        }
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            self.set_info(dux_core::project_prose::delete_project_cancelled_message(
                &project_name,
                self.project_agent_count(&project_id),
            ));
            self.return_to_project_actions(return_to);
            return false;
        }
        let Some(project) = self
            .engine
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
        else {
            self.set_warning(dux_core::project_prose::project_gone_message(
                &project_name,
                dux_core::project_prose::ProjectGoneVerb::Delete,
            ));
            return false;
        };
        let outcome = self.guarded_by(&asked, |app| app.run_delete_project(&project));
        self.settle_guarded(asked, outcome);
        false
    }

    /// Ask again when the project now holds more agents than the dialog painted,
    /// since the confirm was consent to a smaller cascade; returns whether it did.
    fn ask_again_if_project_grew(
        &mut self,
        project_id: &str,
        project_name: &str,
        painted: usize,
        verb: dux_core::project_prose::ProjectGoneVerb,
    ) -> bool {
        let live = self.project_agent_count(project_id);
        if live <= painted {
            return false;
        }
        match &mut self.prompt {
            PromptState::ConfirmDeleteProject { focus, .. }
            | PromptState::ConfirmRemoveProject { focus, .. } => *focus = ConfirmFocus::Cancel,
            _ => {}
        }
        self.set_warning(dux_core::project_prose::project_gained_agents_message(
            project_name,
            live,
            verb,
        ));
        true
    }

    /// Answer the remove-project confirmation after re-reading the target;
    /// cancelling removes nothing and says so.
    pub(crate) fn resolve_confirm_remove_project(&mut self, answer: ConfirmAnswer) -> bool {
        let (project_id, project_name, orphaned, painted, return_to) = match &self.prompt {
            PromptState::ConfirmRemoveProject {
                project_id,
                project_name,
                orphaned,
                agent_count,
                return_to,
                ..
            } => (
                project_id.clone(),
                project_name.clone(),
                *orphaned,
                *agent_count,
                return_to.clone(),
            ),
            _ => return false,
        };
        // A real project's removal needs no re-ask: `run_remove_project` refuses
        // one that has gained any agent at all.
        if answer == ConfirmAnswer::Confirm
            && orphaned
            && self.ask_again_if_project_grew(
                &project_id,
                &project_name,
                painted,
                dux_core::project_prose::ProjectGoneVerb::Remove,
            )
        {
            return false;
        }
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            self.set_info(dux_core::project_prose::remove_project_cancelled_message(
                &project_name,
            ));
            self.return_to_project_actions(return_to);
            return false;
        }
        let gone = dux_core::project_prose::project_gone_message(
            &project_name,
            dux_core::project_prose::ProjectGoneVerb::Remove,
        );
        let outcome = if orphaned {
            if self.project_agent_count(&project_id) == 0 {
                self.set_warning(gone);
                return false;
            }
            self.guarded_by(&asked, |app| {
                app.run_remove_orphaned_project(project_id, project_name)
            })
        } else {
            let Some(project) = self
                .engine
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .cloned()
            else {
                self.set_warning(gone);
                return false;
            };
            self.guarded_by(&asked, |app| app.run_remove_project(&project))
        };
        self.settle_guarded(asked, outcome);
        false
    }

    /// Stop the tab the dialog named through the engine command the browser and
    /// the command line send, so its guards and its sentence are theirs.
    pub(super) fn resolve_confirm_stop_tab(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, tab_id) = match &self.prompt {
            PromptState::ConfirmStopTab {
                session_id, tab_id, ..
            } => (session_id.clone(), tab_id.clone()),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel {
            return false;
        }
        let Some(stopped) = self.guarded_by(&asked, |app| app.row_stop_tab(&session_id, &tab_id))
        else {
            return false;
        };
        match stopped {
            Ok(outcome) => {
                self.engine.sync_has_active_processes();
                self.rebuild_left_items();
                if let Some(status) = outcome.status {
                    self.set_info(dux_core::status_text::StatusText::from_parts(
                        status.message,
                        status.segments,
                    ));
                }
            }
            Err(error) => match super::attachment_presence::attached_refusal(error) {
                Ok(refused) => self.reopen_naming_attached(asked, refused),
                Err(error) => self.set_error(error.to_string()),
            },
        }
        false
    }

    pub(super) fn resolve_confirm_close_tab(&mut self, answer: ConfirmAnswer) -> bool {
        let (session_id, tab_id) = match &self.prompt {
            PromptState::ConfirmCloseTab {
                session_id, tab_id, ..
            } => (session_id.clone(), tab_id.clone()),
            _ => return false,
        };
        let asked = std::mem::replace(&mut self.prompt, PromptState::None);
        if answer == ConfirmAnswer::Cancel || self.refuse_row_change_of(&session_id) {
            return false;
        }
        if let Err(in_the_way) = self.engine.check_admission(
            &self
                .engine
                .tab_admission(&session_id, TabId::new(tab_id.clone())),
        ) {
            self.set_error(self.engine.terminal_refusal(&in_the_way));
            return false;
        }
        // Judged against the whole row, reserving only the tab that ends.
        let judged = self.engine.pty_row_scope(&tab_id);
        let scope = dux_core::engine::Engine::pty_scope(&tab_id);
        let _reservation = match self.guarded_by(&asked, |app| {
            app.engine.reserve_destruction_judging(&judged, scope)
        }) {
            Ok(reservation) => reservation,
            Err(refused) => {
                self.reopen_naming_attached(asked, refused);
                return false;
            }
        };
        // Read both names off the pre-close strip, since labels can renumber
        // after the close; built the same way the web's status is.
        let closed_label = self
            .engine
            .tab_prose_label(SessionIdRef::new(&session_id), TabIdRef::new(&tab_id));
        let successor_label = self
            .engine
            .successor_slot_tab(SessionIdRef::new(&session_id))
            .map(|t| TabId::new(t.id.clone()))
            .and_then(|id| {
                self.engine
                    .tab_prose_label(SessionIdRef::new(&session_id), id.as_ref_id())
            });
        // The strip as the user saw it, and whether the tab on screen is the one
        // going: a close lands beside the closed tab like a browser tab.
        let strip_before = self.session_tab_ids(&session_id);
        let closing_the_tab_on_screen = self.focused_tab_id(&session_id) == tab_id;
        let Some(closed) = self.row_close_tab(&session_id, &tab_id) else {
            return false;
        };
        match closed {
            Ok(outcome) => {
                // The neighbour decides where the user lands when the tab on screen
                // closed; otherwise a promotion, then a live sibling, then the slot tab.
                let strip_now = self.session_tab_ids(&session_id);
                let neighbour = closing_the_tab_on_screen
                    .then(|| dux_core::agent_tabs::tab_after_close(&strip_before, &tab_id))
                    .flatten()
                    .filter(|id| strip_now.iter().any(|now| now == id))
                    .map(str::to_string);
                let target = match (neighbour, &outcome.promoted) {
                    (Some(neighbour), _) => neighbour,
                    (None, Some(promoted)) => promoted.as_str().to_string(),
                    (None, None) => self.engine.first_live_tab(&session_id).unwrap_or_else(|| {
                        self.engine
                            .slot_tab_id_of(SessionIdRef::new(&session_id))
                            .as_str()
                            .to_string()
                    }),
                };
                self.set_focused_tab(&session_id, &target);
                self.rebuild_left_items();
                // A close that took the agent's last live tab, or promoted a new
                // first tab, changed more than the tab acted on, so the line says so.
                let detached_tail = if outcome.detached {
                    " That was the agent's last live tab, so the agent detached. It stays in Projects and can be reopened at any time."
                } else {
                    " The agent's other tabs are still running."
                };
                match (&outcome.promoted, &closed_label, &successor_label) {
                    (Some(_), Some(closed), Some(next)) => self.set_info(format!(
                        "Closed the first tab, {closed}. {next} took its place as the agent's first tab.{detached_tail}"
                    )),
                    (Some(_), None, Some(next)) => self.set_info(format!(
                        "Closed the agent's first tab. {next} took its place as the agent's first tab.{detached_tail}"
                    )),
                    (_, Some(closed), _) => {
                        self.set_info(format!("Closed the {closed} tab.{detached_tail}"));
                    }
                    (_, None, _) => self.set_info(format!("Tab closed.{detached_tail}")),
                }
            }
            Err(e) => {
                self.set_error(format!("Could not close the tab: {e}"));
            }
        }
        false
    }

    pub(super) fn resolve_confirm_kill_running(&mut self, answer: ConfirmAnswer) -> bool {
        let confirm_prompt = match &self.prompt {
            PromptState::ConfirmKillRunning(confirm_prompt) => confirm_prompt.clone(),
            _ => return false,
        };
        if answer == ConfirmAnswer::Cancel {
            self.prompt = PromptState::KillRunning(confirm_prompt.previous);
            self.set_info(
                "Kill cancelled. Your running agents and companion terminals are unchanged.",
            );
            return false;
        }

        // The dialog asks about ending processes, not people: the guard refuses
        // while somebody else is attached, and the dialog reopens naming them.
        let asked = PromptState::ConfirmKillRunning(confirm_prompt.clone());
        let judged = self.kill_running_judged_scope(&confirm_prompt.target_ids);
        let scope = self.kill_running_scope(&confirm_prompt.target_ids);
        let _reservation = match self.guarded_by(&asked, |app| {
            app.engine.reserve_destruction_judging(&judged, scope)
        }) {
            Ok(reservation) => reservation,
            Err(refused) => {
                self.reopen_naming_attached(asked, refused);
                return false;
            }
        };
        self.prompt = PromptState::None;
        let (agents, terminals, already_gone) =
            self.kill_runtime_targets(&confirm_prompt.target_ids);
        let killed = agents + terminals;
        if killed == 0 {
            self.set_warning(
                "The selected agents or terminals were already gone, so there was nothing left to kill. Refresh Kill Running if you want to review the current runtime list.",
            );
            return false;
        }

        let message = killed_runtime_message(agents, terminals, already_gone);
        if already_gone > 0 {
            self.set_warning(message);
        } else {
            self.set_info(message);
        }
        false
    }

    pub(super) fn resolve_confirm_quit(&mut self, answer: ConfirmAnswer) -> bool {
        let PromptState::ConfirmQuit { attached, .. } = &self.prompt else {
            return answer == ConfirmAnswer::Confirm;
        };
        let attached = attached.clone();
        if answer == ConfirmAnswer::Confirm {
            // Once reserved, nobody can attach to anything here until dux has gone.
            if let Err(now) = self.engine.reserve_quit(&attached) {
                self.prompt.name_attached(now.blockers);
                self.forget_buttons_until_redrawn();
                self.set_warning(
                    "Since this opened, the devices in the way of quitting have changed. Check \
                     who is listed now, then confirm again to quit.",
                );
                return false;
            }
        }
        self.prompt = PromptState::None;
        answer == ConfirmAnswer::Confirm
    }

    pub(crate) fn resolve_confirm_discard_file(&mut self, answer: ConfirmAnswer) -> bool {
        let (file_path, kind, plain_folder) = match &self.prompt {
            PromptState::ConfirmDiscardFile {
                file_path,
                kind,
                plain_folder,
                ..
            } => (file_path.clone(), kind.clone(), *plain_folder),
            _ => return false,
        };
        self.prompt = PromptState::None;
        if answer == ConfirmAnswer::Confirm && plain_folder {
            self.start_plain_folder_discard(&file_path, &kind);
            return false;
        }
        // A folder is deleted whole on a worker, which re-checks live status
        // before it removes anything (see `changes_tree`).
        if answer == ConfirmAnswer::Confirm && kind != dux_core::model::ChangedFileKind::File {
            let folder = ChangedFile {
                status: "?".to_string(),
                path: file_path,
                additions: 0,
                deletions: 0,
                binary: false,
                diff_excluded: false,
                renamed_from: None,
                kind,
                non_utf8_name: false,
            };
            self.start_folder_op(FolderOp::Delete, &folder);
            return false;
        }
        // Discard is the most destructive changes action, so the folder-driven
        // gate applies here too instead of handing git a folder it cannot answer for.
        if answer == ConfirmAnswer::Confirm
            && let Some(worktree) = self.changes_worktree_for_selection()
        {
            // Classified against live git status on the discard's worker just before
            // it acts, so delete-versus-restore agrees with the worktree as it is then.
            let Some(session_id) = self.selected_session().map(|session| session.id.clone()) else {
                return false;
            };
            match self.row_discard_file(&session_id, worktree, file_path) {
                Some(Ok(reaction)) => self.apply_reaction(reaction),
                Some(Err(e)) => {
                    self.set_engine_error_or(&e, |err| format!("Discard failed: {err}").into());
                }
                None => {}
            }
        }
        false
    }

    /// Resolve the create-initial-commit prompt: confirm dispatches the commit to
    /// a worker that registers the project, cancel leaves the repo untouched.
    pub(crate) fn resolve_confirm_create_initial_commit(&mut self, answer: ConfirmAnswer) -> bool {
        let (path, name) = match &self.prompt {
            PromptState::ConfirmCreateInitialCommit { path, name, .. } => {
                (path.clone(), name.clone())
            }
            _ => return false,
        };
        self.prompt = PromptState::None;
        if answer == ConfirmAnswer::Cancel {
            self.set_info(
                "Add cancelled. A project needs at least one commit, so run \"git commit\" (or re-add and confirm) to create the initial commit.",
            );
            return false;
        }
        // The commit runs on a worker; completion posts `InitialCommitCreated`,
        // whose reaction registers the project.
        self.dispatch_create_initial_commit(&path, name);
        false
    }

    /// Resolve the adopt-a-folder prompt: confirm dispatches git init, seed and
    /// initial commit to a worker; cancel restores the browser.
    pub(crate) fn resolve_confirm_init_repo(&mut self, answer: ConfirmAnswer) -> bool {
        let (path, name, return_prompt) =
            match std::mem::replace(&mut self.prompt, PromptState::None) {
                PromptState::ConfirmInitRepo {
                    path,
                    name,
                    return_prompt,
                    ..
                } => (path, name, return_prompt),
                other => {
                    self.prompt = other;
                    return false;
                }
            };
        if answer == ConfirmAnswer::Cancel {
            // Restore the browser exactly as the user left it rather than
            // rebuilding it at the start directory.
            self.prompt = *return_prompt;
            return false;
        }
        self.dispatch_init_repo(&path, name);
        false
    }

    pub(super) fn resolve_confirm_non_default_branch(&mut self) -> bool {
        let (add, branch, checkout_default, default_branch) = match &self.prompt {
            PromptState::ConfirmNonDefaultBranch {
                add,
                current_branch,
                kind,
                checkout_default,
                ..
            } => {
                let default_branch = match kind {
                    BranchWarningKind::Known { default_branch } => Some(default_branch.clone()),
                    BranchWarningKind::Heuristic => None,
                };
                (
                    add.clone(),
                    current_branch.clone(),
                    *checkout_default && default_branch.is_some(),
                    default_branch,
                )
            }
            _ => return false,
        };
        // The box decides the base: ticked, new worktrees branch from the
        // default it checks out; unticked, from the branch the folder is on.
        let leading_branch = dux_core::add_project_plan::project_base_at_add(
            Some(branch.as_str()),
            default_branch.as_deref(),
            if checkout_default {
                dux_core::add_project_plan::DefaultCheckout::CheckOutDefault
            } else {
                dux_core::add_project_plan::DefaultCheckout::StayOnCurrent
            },
        )
        .into_branch();
        self.prompt = PromptState::None;
        if checkout_default {
            // Safe: `checkout_default` is only true when `default_branch` is `Some`.
            let target = default_branch.expect("checkout_default implies known default branch");
            let action = NonDefaultBranchAction::AddProject {
                path: add.path,
                name: add.name,
                leading_branch,
            };
            self.dispatch_non_default_branch_checkout(
                action,
                target,
                "before adding the project",
                None,
            );
        } else if let Err(e) = self.finish_add_project(&add.path, &add.name, branch, leading_branch)
        {
            self.set_error(format!("{e:#}"));
        }
        false
    }

    pub(super) fn resolve_confirm_use_existing_branch(&mut self, answer: ConfirmAnswer) -> bool {
        let old_prompt = std::mem::replace(&mut self.prompt, PromptState::None);
        let PromptState::ConfirmUseExistingBranch {
            mut request,
            branch_name,
            ..
        } = old_prompt
        else {
            return false;
        };
        if answer == ConfirmAnswer::Cancel {
            return false;
        }
        if let CreateAgentRequest::NewProject {
            use_existing_branch,
            ..
        }
        | CreateAgentRequest::PullRequest {
            use_existing_branch,
            ..
        } = &mut request
        {
            *use_existing_branch = true;
        }
        let msg = match &request {
            CreateAgentRequest::NewProject { project, .. }
            | CreateAgentRequest::PullRequest { project, .. } => {
                dux_core::status_text![
                    "Attaching to existing branch ",
                    q(&branch_name),
                    " for project ",
                    q(&project.name),
                    " and launching a fresh session..."
                ]
            }
            // Unreachable: only the two arms above raise the existing-branch
            // confirmation, and a standalone create makes no branch.
            CreateAgentRequest::ForkSession { .. }
            | CreateAgentRequest::ExistingManagedWorktree { .. }
            | CreateAgentRequest::ForkExternalWorktree { .. }
            | CreateAgentRequest::Standalone { .. }
            | CreateAgentRequest::StandaloneInNewFolder { .. } => unreachable!(),
        };
        if let Err(e) = self.dispatch_create_agent_request(request, msg) {
            self.set_error(format!("{e:#}"));
        }
        false
    }

    pub(super) fn set_rename_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::RenameSession {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::RenameSession { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
            *focus = RenameSessionFocus::Input;
        }
    }

    pub(super) fn set_standalone_name_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::NameStandaloneAgent {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::NameStandaloneAgent { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space. A click in
            // the field gives it focus.
            *focus = NameStandaloneAgentFocus::Input;
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
        }
    }

    pub(super) fn set_name_new_agent_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::NameNewAgent {
            input: input_area, ..
        } = self.overlay_layout.active
        else {
            return;
        };
        if let PromptState::NameNewAgent { input, focus, .. } = &mut self.prompt {
            // The single-line renderer pads by one leading space.
            input.cursor =
                cursor_from_single_line_click(&input.text, input.cursor, input_area, 1, column);
            *focus = NameNewAgentFocus::Input;
        }
    }

    pub(super) fn set_macro_name_cursor_from_mouse(&mut self, column: u16) {
        let OverlayMouseLayout::EditMacros { name_input, .. } = self.overlay_layout.active else {
            return;
        };
        if let Some(state) = self.macro_edit_state_mut() {
            // The single-line renderer pads by one leading space.
            state.name_input.cursor = cursor_from_single_line_click(
                &state.name_input.text,
                state.name_input.cursor,
                name_input,
                1,
                column,
            );
        }
    }

    pub(super) fn set_macro_text_cursor_from_mouse(&mut self, column: u16, row: u16) {
        let OverlayMouseLayout::EditMacros { text_input, .. } = self.overlay_layout.active else {
            return;
        };
        if let Some(state) = self.macro_edit_state_mut() {
            let display_row = usize::from(row.saturating_sub(text_input.y));
            // The multiline renderer pads by one leading space per line.
            let display_col = usize::from(column.saturating_sub(text_input.x)).saturating_sub(1);
            state
                .text_input
                .set_cursor_from_display_pos(display_row, display_col);
        }
    }

    /// Move focus between the rename modal's name field and its conditional
    /// rename-branch checkbox.
    fn focus_next_rename_session_control(&mut self, direction: FocusStep) {
        if let PromptState::RenameSession {
            focus,
            branch_named,
            ..
        } = &mut self.prompt
        {
            // The checkbox stop is conditional: a standalone agent's rename does
            // not render one, and focus must not move off screen.
            let branch_named = *branch_named;
            *focus = next_focus(
                &[
                    (RenameSessionFocus::Input, true),
                    (RenameSessionFocus::RenameBranchCheckbox, branch_named),
                ],
                *focus,
                direction,
            );
        }
    }

    pub(super) fn toggle_rename_session_branch(&mut self) {
        if let PromptState::RenameSession {
            rename_branch,
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = RenameSessionFocus::RenameBranchCheckbox;
            *rename_branch = !*rename_branch;
        }
    }

    fn focus_next_name_new_agent_control(&mut self, direction: FocusStep) {
        if let PromptState::NameNewAgent {
            request,
            review_copy,
            focus,
            ..
        } = &mut self.prompt
        {
            // The stops in Tab order: only fresh project agents expose the copy
            // box, and the review-copy box exists only while it is being asked.
            let mut ring = vec![
                NameNewAgentFocus::Input,
                NameNewAgentFocus::RandomizedNameCheckbox,
            ];
            if matches!(request, CreateAgentRequest::NewProject { .. }) {
                ring.push(NameNewAgentFocus::CopyChangesCheckbox);
            }
            if review_copy.is_some() {
                ring.push(NameNewAgentFocus::ReviewCopyCheckbox);
            }
            let at = ring.iter().position(|stop| stop == focus).unwrap_or(0);
            *focus = if direction == FocusStep::Forward {
                ring[(at + 1) % ring.len()]
            } else {
                ring[(at + ring.len() - 1) % ring.len()]
            };
        }
    }

    fn toggle_focused_name_new_agent_checkbox(&mut self) {
        let focus = match &self.prompt {
            PromptState::NameNewAgent { focus, .. } => *focus,
            _ => return,
        };
        match focus {
            NameNewAgentFocus::RandomizedNameCheckbox => {
                self.toggle_name_new_agent_randomized_name();
            }
            NameNewAgentFocus::CopyChangesCheckbox => self.toggle_name_new_agent_copy_changes(),
            NameNewAgentFocus::ReviewCopyCheckbox => self.toggle_name_new_agent_review_copy(),
            NameNewAgentFocus::Input => {}
        }
    }

    pub(super) fn toggle_name_new_agent_copy_changes(&mut self) {
        if let PromptState::NameNewAgent {
            request,
            copy_changes,
            focus,
            ..
        } = &mut self.prompt
            && matches!(request, CreateAgentRequest::NewProject { .. })
        {
            *focus = NameNewAgentFocus::CopyChangesCheckbox;
            *copy_changes = !*copy_changes;
        }
    }

    pub(super) fn toggle_name_new_agent_review_copy(&mut self) {
        if let PromptState::NameNewAgent {
            review_copy: Some(question),
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = NameNewAgentFocus::ReviewCopyCheckbox;
            question.agreed = !question.agreed;
        }
    }

    pub(super) fn toggle_name_new_agent_randomized_name(&mut self) {
        if let PromptState::NameNewAgent {
            input,
            randomize_name,
            randomized_name,
            focus,
            ..
        } = &mut self.prompt
        {
            *focus = NameNewAgentFocus::RandomizedNameCheckbox;
            flip_randomized_name(input, randomize_name, randomized_name);
        }
    }

    /// Flip the standalone name step's pet name box, which only a new folder's
    /// step has.
    pub(super) fn toggle_name_standalone_agent_randomized_name(&mut self) {
        if let PromptState::NameStandaloneAgent {
            folder: StandaloneFolder::New,
            input,
            randomize_name,
            randomized_name,
            focus,
        } = &mut self.prompt
        {
            *focus = NameStandaloneAgentFocus::RandomizedNameCheckbox;
            flip_randomized_name(input, randomize_name, randomized_name);
        }
    }

    /// A click on one of the delete-agent dialog's two branch boxes, which
    /// toggles it only while it is offered and enabled.
    fn toggle_delete_agent_branch_box(&mut self, checkbox_id: OverlayCheckboxId) {
        let PromptState::ConfirmDeleteAgent {
            delete_worktree,
            delete_branch,
            delete_other_branches,
            offer,
            focus,
            target,
            ..
        } = &mut self.prompt
        else {
            return;
        };
        if !target.offers_branch_checkbox(if *delete_worktree {
            dux_core::engine::WorktreeOnDelete::Remove
        } else {
            dux_core::engine::WorktreeOnDelete::Keep
        }) {
            return;
        }
        match checkbox_id {
            OverlayCheckboxId::DeleteAgentBranch if offer.current_answerable() => {
                *delete_branch = Some(!offer.current_ticked(*delete_branch));
                *focus = DeleteAgentFocus::BranchCheckbox;
            }
            OverlayCheckboxId::DeleteAgentOtherBranches if offer.others_answerable() => {
                *delete_other_branches = Some(!offer.others_ticked(*delete_other_branches));
                *focus = DeleteAgentFocus::OtherBranchesCheckbox;
            }
            _ => {}
        }
    }

    pub(super) fn toggle_overlay_checkbox(&mut self, checkbox_id: OverlayCheckboxId) {
        match checkbox_id {
            OverlayCheckboxId::DeleteAgentWorktree => {
                if let PromptState::ConfirmDeleteAgent {
                    delete_worktree,
                    focus,
                    target,
                    ..
                } = &mut self.prompt
                    && target.offers_worktree_checkbox()
                {
                    *delete_worktree = !*delete_worktree;
                    *focus = DeleteAgentFocus::WorktreeCheckbox;
                }
            }
            OverlayCheckboxId::DeleteAgentBranch | OverlayCheckboxId::DeleteAgentOtherBranches => {
                self.toggle_delete_agent_branch_box(checkbox_id);
            }
            OverlayCheckboxId::DeleteAgentFolder => {
                if let PromptState::ConfirmDeleteAgent { target, focus, .. } = &mut self.prompt
                    && target.offers_folder_checkbox()
                {
                    toggle_folder_box(target);
                    *focus = DeleteAgentFocus::FolderCheckbox;
                }
            }
            OverlayCheckboxId::RecreateRestartTabs => {
                if let PromptState::ConfirmRecreateWorkingCopy {
                    restart_offer,
                    restart_tabs,
                    focus,
                    ..
                } = &mut self.prompt
                    && !restart_offer.is_empty()
                {
                    *restart_tabs = !*restart_tabs;
                    *focus = RecreateWorkingCopyFocus::RestartCheckbox;
                }
            }
            OverlayCheckboxId::DeleteWorktreeBranch
            | OverlayCheckboxId::DeleteLeftoverFolderBranches => {
                self.toggle_worktree_manager_branch_box();
            }
            OverlayCheckboxId::RenameSessionBranch => {
                self.toggle_rename_session_branch();
            }
            OverlayCheckboxId::NonDefaultBranchCheckoutDefault => {
                if let PromptState::ConfirmNonDefaultBranch {
                    kind,
                    checkout_default,
                    focus,
                    ..
                } = &mut self.prompt
                    && matches!(kind, BranchWarningKind::Known { .. })
                {
                    *checkout_default = !*checkout_default;
                    *focus = ConfirmNonDefaultBranchFocus::Checkbox;
                }
            }
            OverlayCheckboxId::NameNewAgentRandomizedPetName => {
                self.toggle_name_new_agent_randomized_name();
            }
            OverlayCheckboxId::NameNewAgentCopyChanges => {
                self.toggle_name_new_agent_copy_changes();
            }
            OverlayCheckboxId::NameNewAgentReviewCopy => {
                self.toggle_name_new_agent_review_copy();
            }
            OverlayCheckboxId::CloneProjectRandomizedPetName => {
                self.toggle_clone_randomized_name();
            }
            OverlayCheckboxId::CloneProjectReviewCopy => {
                self.toggle_pr_clone_review_copy();
            }
            OverlayCheckboxId::NameStandaloneAgentRandomizedPetName => {
                self.toggle_name_standalone_agent_randomized_name();
            }
            OverlayCheckboxId::ConfigReloadRecoverOldConfig => {
                if let PromptState::ConfigReloadFailed {
                    recover_old_config,
                    focus,
                    ..
                } = &mut self.prompt
                {
                    *recover_old_config = !*recover_old_config;
                    *focus = ConfigReloadFailedFocus::Checkbox;
                }
            }
        }
    }

    fn handle_prompt_mouse_down(&mut self, mouse: MouseEvent) -> bool {
        let Some(target) = self.prompt_mouse_target(mouse.column, mouse.row) else {
            self.dismiss_prompt_on_outside_click(mouse);
            return false;
        };
        if let Some(button) = ButtonPressedTarget::from_prompt_target(target) {
            self.pressed_button = Some(PressedButton {
                target: button,
                inside: true,
            });
            false
        } else {
            self.dispatch_prompt_target_action(target, mouse)
        }
    }

    fn handle_prompt_mouse_drag(&mut self, mouse: MouseEvent) {
        let Some(target) = self.pressed_button.map(|pressed| pressed.target) else {
            return;
        };
        let still_inside = match self.prompt_mouse_target(mouse.column, mouse.row) {
            Some(candidate) => ButtonPressedTarget::from_prompt_target(candidate) == Some(target),
            None => false,
        };
        if let Some(pressed) = self.pressed_button.as_mut() {
            pressed.inside = still_inside;
        }
    }

    fn handle_prompt_mouse_up(&mut self, mouse: MouseEvent) -> bool {
        let Some(pressed) = self.pressed_button.take() else {
            return false;
        };
        let still_inside = match self.prompt_mouse_target(mouse.column, mouse.row) {
            Some(target) => ButtonPressedTarget::from_prompt_target(target) == Some(pressed.target),
            None => false,
        };
        if still_inside {
            self.activate_button(pressed.target)
        } else {
            false
        }
    }

    pub(super) fn handle_prompt_mouse(&mut self, mouse: MouseEvent) -> bool {
        let exit = self.dispatch_prompt_mouse(mouse);
        // A click that closed or replaced a Confirm dialog takes its body
        // scroll with it, before any frame is drawn.
        self.forget_confirm_scroll_of_a_closed_dialog();
        exit
    }

    fn dispatch_prompt_mouse(&mut self, mouse: MouseEvent) -> bool {
        if let Some(result) = self.handle_first_load_prompt_mouse(mouse) {
            return result;
        }
        if let Some(result) = self.handle_confirm_body_wheel(mouse) {
            return result;
        }
        let outside_press =
            if overlay_dismiss::click_outside_frame(self.overlay_layout.frame.get(), mouse) {
                PressPlace::Outside
            } else {
                PressPlace::Inside
            };
        if let Some(result) = self.handle_resource_monitor_mouse(mouse, outside_press) {
            return result;
        }
        if let Some(result) = self.handle_debug_input_mouse(mouse, outside_press) {
            return result;
        }
        if let Some(result) = self.handle_startup_command_logs_mouse(mouse) {
            return result;
        }
        if let Some(result) = self.handle_project_lists_wheel(mouse) {
            return result;
        }

        if matches!(self.prompt, PromptState::None) {
            self.pressed_button = None;
            return false;
        }

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.handle_prompt_mouse_down(mouse),
            MouseEventKind::Drag(MouseButton::Left) => {
                self.handle_prompt_mouse_drag(mouse);
                false
            }
            MouseEventKind::Up(MouseButton::Left) => self.handle_prompt_mouse_up(mouse),
            _ => false,
        }
    }

    pub(super) fn click_browse_project_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        // A click into the explorer is where the keys go next.
        self.focus_standalone_picker(PickerHalf::Explorer);
        self.set_browser_selection(index);
        if double_click {
            self.open_selected_browser_entry();
        }
    }

    pub(super) fn click_project_picker_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        if let PromptState::PickProject { entries, list, .. } = &mut self.prompt {
            let visible_items = list.visible_indices(entries, pick_project_matches).len();
            if index < visible_items {
                list.selected = index;
            }
        }
        if double_click && let Err(err) = self.confirm_project_chooser_selection() {
            self.set_error(format!("{err:#}"));
        }
    }

    pub(super) fn click_macro_text_input(&mut self, mouse: MouseEvent) {
        let double_click = self.register_mouse_click(MouseClickTarget::MacroTextInput, None);
        self.focus_macro_edit_control(MacroEditFocus::Text);
        self.set_macro_text_cursor_from_mouse(mouse.column, mouse.row);
        if double_click {
            self.input_target = InputTarget::MacroText;
        }
    }

    pub(super) fn click_macro_list_item(&mut self, index: usize) {
        let double_click = self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index));
        self.set_macro_list_selection(index);
        if double_click {
            self.open_selected_macro_for_edit();
        }
    }

    pub(super) fn click_macro_surface_option(&mut self, index: usize) {
        self.focus_macro_edit_control(MacroEditFocus::Surface);
        let picked = [
            MacroSurface::Agent,
            MacroSurface::Terminal,
            MacroSurface::Both,
        ]
        .get(index)
        .copied();
        if let (Some(picked), Some(state)) = (picked, self.macro_edit_state_mut()) {
            state.surface = picked;
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per prompt mouse target, each handing it to the method that acts on it"
    )]
    fn dispatch_prompt_target_action(
        &mut self,
        target: PromptMouseTarget,
        mouse: MouseEvent,
    ) -> bool {
        match target {
            PromptMouseTarget::CommandInput => {
                self.set_command_palette_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::CommandItem(index) => {
                self.click_command_palette_item(index);
            }
            PromptMouseTarget::BrowseProjectInput => {
                self.set_browser_input_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::PickProjectInput => {
                self.set_pick_project_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::StartupCommandLogsInput => {
                self.set_startup_command_logs_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::BrowseProjectItem(index) => {
                self.click_browse_project_item(index);
            }
            PromptMouseTarget::StandaloneChooserInput => {
                self.set_standalone_chooser_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::StandaloneChooserItem(index) => {
                self.click_standalone_chooser_item(index);
            }
            PromptMouseTarget::PickEditorItem(index) => {
                self.click_editor_item(index);
            }
            PromptMouseTarget::PickProjectWorktreeItem(index) => {
                self.click_project_worktree_item(index);
            }
            PromptMouseTarget::ManageWorktreeItem(index) => {
                self.click_manage_worktree_item(index);
            }
            PromptMouseTarget::LeftoverFolderActionItem(index) => {
                self.click_leftover_folder_action_item(index);
            }
            PromptMouseTarget::PickProjectItem(index) => {
                self.click_project_picker_item(index);
            }
            PromptMouseTarget::ProjectActionItem(index) => {
                let double_click =
                    if self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index)) {
                        ClickCount::Double
                    } else {
                        ClickCount::Single
                    };
                self.click_project_action_row(index, double_click);
            }
            PromptMouseTarget::ChangeBaseBranchInput => {
                self.set_change_base_branch_filter_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::ChangeBaseBranchItem(index) => {
                let double_click =
                    if self.register_mouse_click(MouseClickTarget::CommandPalette, Some(index)) {
                        ClickCount::Double
                    } else {
                        ClickCount::Single
                    };
                self.click_change_base_branch_row(index, double_click);
            }
            PromptMouseTarget::StartupCommandLogItem(index) => {
                self.click_startup_command_log_item(index);
            }
            PromptMouseTarget::SetTailscaleModeItem(index) => {
                self.click_tailscale_mode_item(index);
            }
            PromptMouseTarget::PullRequestItem(index) => {
                self.click_pull_request_item(index);
            }
            PromptMouseTarget::ChangeThemeItem(index) => {
                self.click_theme_item(index);
            }
            PromptMouseTarget::ChangeAgentProviderItem(index) => {
                self.click_agent_provider_item(index);
            }
            PromptMouseTarget::ChangeDefaultProviderItem(index) => {
                self.click_default_provider_item(index);
            }
            PromptMouseTarget::ChangeProjectDefaultProviderItem(index) => {
                self.click_project_default_provider_item(index);
            }
            PromptMouseTarget::RuntimeKillInput => {
                self.set_kill_running_search_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::RuntimeKillItem(index) => {
                self.set_kill_running_hovered(index);
                self.toggle_hovered_kill_running_selection();
            }
            PromptMouseTarget::Checkbox(checkbox_id) => {
                self.toggle_overlay_checkbox(checkbox_id);
            }
            PromptMouseTarget::RenameInput => {
                self.set_rename_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::NameNewAgentInput => {
                self.set_name_new_agent_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::CloneAddressInput => {
                self.set_clone_cursor_from_mouse(CloneProjectFocus::Address, mouse.column);
            }
            PromptMouseTarget::CloneDestinationInput => {
                self.set_clone_cursor_from_mouse(CloneProjectFocus::Destination, mouse.column);
            }
            PromptMouseTarget::CloneAgentNameInput => {
                self.set_clone_cursor_from_mouse(CloneProjectFocus::AgentName, mouse.column);
            }
            PromptMouseTarget::PullRequestInput => {
                self.set_pull_request_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::AttachPullRequestInput => {
                self.set_attach_pull_request_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::NameStandaloneAgentInput => {
                self.set_standalone_name_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::PullRequestChooseProject
            | PromptMouseTarget::NameStandaloneAgentUseExisting => {}
            PromptMouseTarget::StartupCommandInput => {
                self.click_startup_command_input(mouse);
            }
            PromptMouseTarget::MacroNameInput => {
                self.focus_macro_edit_control(MacroEditFocus::Name);
                self.set_macro_name_cursor_from_mouse(mouse.column);
            }
            PromptMouseTarget::MacroTextInput => {
                self.click_macro_text_input(mouse);
            }
            PromptMouseTarget::MacroListItem(index) => {
                self.click_macro_list_item(index);
            }
            PromptMouseTarget::MacroSurfaceOption(index) => {
                self.click_macro_surface_option(index);
            }
            PromptMouseTarget::RuntimeKillCancel
            | PromptMouseTarget::RuntimeKillHovered
            | PromptMouseTarget::RuntimeKillSelected
            | PromptMouseTarget::RuntimeKillVisible
            | PromptMouseTarget::ConfirmKillCancel
            | PromptMouseTarget::ConfirmKillConfirm
            | PromptMouseTarget::ConfirmDeleteCancel
            | PromptMouseTarget::ConfirmDeleteConfirm
            | PromptMouseTarget::ConfirmDeleteWorktreeCancel
            | PromptMouseTarget::ConfirmDeleteWorktreeConfirm
            | PromptMouseTarget::ConfirmDeleteLeftoverFolderCancel
            | PromptMouseTarget::ConfirmDeleteLeftoverFolderConfirm
            | PromptMouseTarget::ConfirmDeleteTerminalCancel
            | PromptMouseTarget::ConfirmDeleteTerminalConfirm
            | PromptMouseTarget::ConfirmCloseTabCancel
            | PromptMouseTarget::ConfirmCloseTabConfirm
            | PromptMouseTarget::ConfirmStopTabCancel
            | PromptMouseTarget::ConfirmStopTabConfirm
            | PromptMouseTarget::ConfirmDetachAgentCancel
            | PromptMouseTarget::ConfirmDetachAgentConfirm
            | PromptMouseTarget::ConfirmRecreateWorkingCopyCancel
            | PromptMouseTarget::ConfirmRecreateWorkingCopyConfirm
            | PromptMouseTarget::ConfirmCheckoutDefaultBranchCancel
            | PromptMouseTarget::ConfirmCheckoutDefaultBranchConfirm
            | PromptMouseTarget::ConfirmDeleteProjectCancel
            | PromptMouseTarget::ConfirmDeleteProjectConfirm
            | PromptMouseTarget::ConfirmRemoveProjectCancel
            | PromptMouseTarget::ConfirmRemoveProjectConfirm
            | PromptMouseTarget::ConfirmDeleteMacroCancel
            | PromptMouseTarget::ConfirmDeleteMacroConfirm
            | PromptMouseTarget::MacroCancel
            | PromptMouseTarget::MacroSave
            | PromptMouseTarget::ConfigureFieldCancel
            | PromptMouseTarget::ConfigureFieldSave
            | PromptMouseTarget::CloneChooseExisting
            | PromptMouseTarget::ConfirmQuitCancel
            | PromptMouseTarget::ConfirmQuitConfirm
            | PromptMouseTarget::ConfirmDiscardCancel
            | PromptMouseTarget::ConfirmDiscardConfirm
            | PromptMouseTarget::ConfirmCreateInitialCommitCancel
            | PromptMouseTarget::ConfirmCreateInitialCommitConfirm
            | PromptMouseTarget::ConfirmInitRepoCancel
            | PromptMouseTarget::ConfirmInitRepoConfirm
            | PromptMouseTarget::ConfirmNonDefaultBranchCancel
            | PromptMouseTarget::ConfirmNonDefaultBranchAdd
            | PromptMouseTarget::ConfirmUseExistingBranchCancel
            | PromptMouseTarget::ConfirmUseExistingBranchUse
            | PromptMouseTarget::ConfigReloadFailedClose
            | PromptMouseTarget::ConfigReloadFailedApply
            | PromptMouseTarget::AddProjectFailedOk
            | PromptMouseTarget::AgentInfoClose
            | PromptMouseTarget::ProjectInfoClose
            | PromptMouseTarget::ConfirmChangeBaseBranchCancel
            | PromptMouseTarget::ConfirmChangeBaseBranchConfirm
            | PromptMouseTarget::FirstLoadPrimary
            | PromptMouseTarget::FirstLoadSecondary
            | PromptMouseTarget::FirstLoadLink
            | PromptMouseTarget::StartupCommandLogsClose => {
                debug_assert!(
                    false,
                    "button target {target:?} should be dispatched via activate_button, not \
                     dispatch_prompt_target_action"
                );
            }
        }

        false
    }

    /// Fire the action for a button pressed and released over its own bounds.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per button, each handing it to the method that acts on it"
    )]
    fn activate_button(&mut self, button: ButtonPressedTarget) -> bool {
        match button {
            // Neither card is a modal, so neither rides `App::pressed_button`;
            // each has its own press field and handler owning the gesture.
            ButtonPressedTarget::TakeOverCard | ButtonPressedTarget::DormantTabCard => false,
            ButtonPressedTarget::PullRequestChooseProject => {
                self.open_pull_request_project_picker();
                false
            }
            ButtonPressedTarget::StandaloneUseExistingFolder => {
                self.open_standalone_agent_browser();
                false
            }
            ButtonPressedTarget::CloneChooseExisting => {
                self.choose_existing_project_from_clone_form();
                false
            }
            ButtonPressedTarget::RuntimeKillCancel => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Cancel);
                false
            }
            ButtonPressedTarget::RuntimeKillHovered => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Hovered);
                false
            }
            ButtonPressedTarget::RuntimeKillSelected => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Selected);
                false
            }
            ButtonPressedTarget::RuntimeKillVisible => {
                self.execute_kill_running_footer_action(KillRunningFooterAction::Visible);
                false
            }
            ButtonPressedTarget::ConfirmKillCancel => {
                self.resolve_confirm_kill_running(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmKillConfirm => {
                self.resolve_confirm_kill_running(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteCancel => {
                self.resolve_confirm_delete_agent(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteConfirm => {
                self.resolve_confirm_delete_agent(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteWorktreeCancel => {
                self.resolve_confirm_delete_worktree(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteWorktreeConfirm => {
                self.resolve_confirm_delete_worktree(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteLeftoverFolderCancel => {
                self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteLeftoverFolderConfirm => {
                self.resolve_confirm_delete_leftover_folder(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteTerminalCancel => {
                self.resolve_confirm_delete_terminal(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteTerminalConfirm => {
                self.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmCloseTabCancel => {
                self.resolve_confirm_close_tab(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmCloseTabConfirm => {
                self.resolve_confirm_close_tab(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmStopTabCancel => {
                self.resolve_confirm_stop_tab(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmStopTabConfirm => {
                self.resolve_confirm_stop_tab(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDetachAgentCancel => {
                self.resolve_confirm_detach_agent(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDetachAgentConfirm => {
                self.resolve_confirm_detach_agent(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmRecreateWorkingCopyCancel => {
                self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmRecreateWorkingCopyConfirm => {
                self.resolve_confirm_recreate_working_copy(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmChangeBaseBranchCancel => {
                self.resolve_confirm_change_base_branch(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmChangeBaseBranchConfirm => {
                self.resolve_confirm_change_base_branch(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ProjectInfoClose => {
                self.close_project_info();
                false
            }
            ButtonPressedTarget::ConfirmCheckoutDefaultBranchCancel => {
                self.resolve_confirm_checkout_default_branch(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmCheckoutDefaultBranchConfirm => {
                self.resolve_confirm_checkout_default_branch(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteProjectCancel => {
                self.resolve_confirm_delete_project(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteProjectConfirm => {
                self.resolve_confirm_delete_project(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmRemoveProjectCancel => {
                self.resolve_confirm_remove_project(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmRemoveProjectConfirm => {
                self.resolve_confirm_remove_project(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDeleteMacroCancel => {
                self.resolve_confirm_delete_macro(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDeleteMacroConfirm => {
                self.resolve_confirm_delete_macro(ConfirmAnswer::Confirm)
            }
            // Focus follows the click first, so the button that renders as armed
            // is the one that acts.
            ButtonPressedTarget::EditMacroCancel => {
                self.focus_macro_edit_control(MacroEditFocus::Cancel);
                self.cancel_macro_edit();
                false
            }
            ButtonPressedTarget::EditMacroSave => {
                self.focus_macro_edit_control(MacroEditFocus::Save);
                self.save_macro_edit();
                false
            }
            ButtonPressedTarget::ConfigureFieldCancel => {
                self.focus_configure_control(ConfigureFieldFocus::Cancel);
                self.cancel_configure_modal();
                false
            }
            ButtonPressedTarget::ConfigureFieldSave => {
                self.focus_configure_control(ConfigureFieldFocus::Save);
                if let Err(err) = self.apply_configure_modal() {
                    self.set_error(format!("{err:#}"));
                }
                false
            }
            ButtonPressedTarget::ConfirmQuitCancel => {
                self.resolve_confirm_quit(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmQuitConfirm => {
                self.resolve_confirm_quit(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmDiscardCancel => {
                self.resolve_confirm_discard_file(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmDiscardConfirm => {
                self.resolve_confirm_discard_file(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmCreateInitialCommitCancel => {
                self.resolve_confirm_create_initial_commit(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmCreateInitialCommitConfirm => {
                self.resolve_confirm_create_initial_commit(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmInitRepoCancel => {
                self.resolve_confirm_init_repo(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmInitRepoConfirm => {
                self.resolve_confirm_init_repo(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfirmNonDefaultBranchCancel
            | ButtonPressedTarget::AgentInfoClose => {
                self.prompt = PromptState::None;
                false
            }
            ButtonPressedTarget::ConfirmNonDefaultBranchAdd => {
                if let PromptState::ConfirmNonDefaultBranch { focus, .. } = &mut self.prompt {
                    *focus = ConfirmNonDefaultBranchFocus::Add;
                }
                self.resolve_confirm_non_default_branch()
            }
            ButtonPressedTarget::ConfirmUseExistingBranchCancel => {
                self.resolve_confirm_use_existing_branch(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfirmUseExistingBranchUse => {
                self.resolve_confirm_use_existing_branch(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::ConfigReloadFailedClose => {
                self.resolve_config_reload_failed(ConfirmAnswer::Cancel)
            }
            ButtonPressedTarget::ConfigReloadFailedApply => {
                self.resolve_config_reload_failed(ConfirmAnswer::Confirm)
            }
            ButtonPressedTarget::AddProjectFailedOk => self.resolve_add_project_failed(),
            // The clicked button takes focus first, so a click and the focused
            // confirm key are the same act reaching the same place.
            ButtonPressedTarget::StartupCommandLogsClose => {
                if let PromptState::StartupCommandLogs(prompt) = &mut self.prompt {
                    prompt.focus = StartupCommandLogFocus::Close;
                }
                self.close_startup_command_logs();
                false
            }
            // The clicked pill takes focus first, so the shared activation path
            // (which reads the focused button) does exactly what the click meant.
            ButtonPressedTarget::FirstLoadPrimary => {
                if let PromptState::FirstLoad(prompt) = &mut self.prompt {
                    prompt.focus = FirstLoadButton::Primary;
                }
                self.activate_first_load_button()
            }
            ButtonPressedTarget::FirstLoadSecondary => {
                if let PromptState::FirstLoad(prompt) = &mut self.prompt {
                    prompt.focus = FirstLoadButton::Secondary;
                }
                self.activate_first_load_button()
            }
            ButtonPressedTarget::FirstLoadLink => self.activate_first_load_link(),
        }
    }

    /// Activate the focused tab of the Center pane's selected agent; `on_dormant`
    /// tells launch from the fullscreen toggle, and `view` marks a fullscreen-seeking launch.
    pub(crate) fn activate_center_agent(
        &mut self,
        on_dormant: OnDormant,
        view: LaunchView,
    ) -> Result<()> {
        if !matches!(self.center_mode, CenterMode::Agent) {
            return Ok(());
        }
        // A row this surface does not drive is only looked at: its card,
        // maximized by the fullscreen-seeking gestures, and nothing started.
        if self.agent_row_card().is_some() {
            self.focus = FocusPane::Center;
            if view == LaunchView::Fullscreen {
                self.fullscreen_overlay = FullscreenOverlay::Agent;
            }
            return Ok(());
        }
        if self.focused_surface() == SessionSurface::Terminal {
            // A terminal is never launched by focus: it exists while it runs.
            // Fullscreen shows the one with focus, and nothing else happens.
            if self.selected_terminal_surface_client().is_some() {
                self.reset_pty_scrollback();
                self.focus = FocusPane::Center;
                if view == LaunchView::Fullscreen {
                    self.input_target = InputTarget::Terminal;
                    self.fullscreen_overlay = FullscreenOverlay::Terminal;
                    let exit_key = self.bindings.label_for(Action::ToggleFullscreen);
                    self.set_info(format!(
                        "Fullscreen terminal. Keys go straight to it. Press {exit_key} to minimize."
                    ));
                }
            }
            return Ok(());
        }
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            let n = self.bindings.label_for(Action::NewAgent);
            self.set_error(format!(
                "No agent selected. Press \"{n}\" to create a new one."
            ));
            return Ok(());
        };
        // Activating brings the agent to the foreground, so refresh its PR status.
        self.engine.spawn_foreground_pr_check(&session_id);
        // Resolve the focused tab so activation acts on the visible tab.
        let tab_id = self.focused_tab_id(&session_id);
        if self.engine.providers.contains_key(TabIdRef::new(&tab_id)) {
            self.reset_pty_scrollback();
            self.input_target = InputTarget::Agent;
            self.fullscreen_overlay = FullscreenOverlay::Agent;
            let exit_key = self.bindings.label_for(Action::ToggleFullscreen);
            self.set_info(format!(
                "Fullscreen. Keys go straight to the agent. Press {exit_key} to minimize."
            ));
        } else if !self
            .engine
            .is_slot_tab_of(SessionIdRef::new(&session_id), TabIdRef::new(&tab_id))
        {
            // A dormant extra tab launches only when the caller allows it;
            // `tab_resume_decision` decides resume inside the launch.
            if on_dormant == OnDormant::Launch {
                self.launch_focused_extra_tab(&session_id, &tab_id, view);
            } else {
                self.exit_interactive_without_launch();
            }
        } else if on_dormant == OnDormant::Launch {
            self.reconnect_selected_session(view)?;
        } else {
            self.exit_interactive_without_launch();
        }
        Ok(())
    }

    /// A fullscreen toggle landing on a dormant tab never launches it: it
    /// minimizes an open overlay, and otherwise does nothing.
    pub(super) fn exit_interactive_without_launch(&mut self) {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None) {
            self.fullscreen_overlay = FullscreenOverlay::None;
            let focus_key = self.bindings.label_for(Action::FocusAgent);
            self.set_info(format!(
                "Minimized. The agent stays dormant; press {focus_key} to relaunch it."
            ));
        }
    }

    pub(super) fn activate_center_agent_from_mouse(&mut self) {
        // A double click maximizes only when the child has no mouse tracking or
        // the tab is dormant, so a mouse-aware child keeps its rapid click pair.
        if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            return;
        }
        // Double-click is the maximize gesture, so a dormant tab launched by
        // it is fullscreen-seeking.
        if let Err(err) = self.activate_center_agent(OnDormant::Launch, LaunchView::Fullscreen) {
            self.set_error(format!("Mouse activation failed: {err}"));
        }
    }

    pub(super) fn handle_center_mouse_wheel(&mut self, mouse: MouseEvent) {
        self.focus = FocusPane::Center;
        if let CenterMode::Diff { ref mut scroll, .. } = self.center_mode {
            let delta = wheel_lines::<usize>();
            if matches!(mouse.kind, MouseEventKind::ScrollDown) {
                let max_scroll =
                    diff_max_scroll(self.last_diff_visual_lines, self.last_diff_height);
                *scroll = scroll.saturating_add(delta).min(max_scroll);
            } else if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                *scroll = scroll.saturating_sub(delta);
            }
            return;
        }

        // Forward the wheel to the child when its `forward_scroll` policy or live
        // alt-screen and mouse state says so; otherwise scroll dux's own scrollback.
        let fs = self.selected_surface_forward_scroll();
        let mouse_mode = if self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            MouseReporting::On
        } else {
            MouseReporting::Off
        };

        if should_forward_wheel(fs, mouse_mode) {
            // Reconstruct the SGR wheel report the child expects, translated to
            // child-relative coordinates; crossterm is 0-based, SGR is 1-based.
            let cb = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                64
            } else {
                65
            };
            let screen_seq =
                format!("\x1b[<{cb};{};{}M", mouse.column + 1, mouse.row + 1).into_bytes();
            let forwarded = if let Some(term_area) = self.mouse_layout.focused_term
                && let Some(translated) =
                    crate::raw_input::translate_sgr_mouse(&screen_seq, term_area.x, term_area.y)
            {
                self.write_into_focused_pty(&translated)
            } else {
                false
            };
            if forwarded {
                // The child repaints in answer to the wheel, output the user caused,
                // so it must not read as the agent working.
                if let Some(id) = self.selected_terminal_surface_id() {
                    self.engine
                        .note_pty_pointer(&id, dux_core::pty::PointerReport::Wheel);
                }
                return;
            }
        }

        let Some(provider) = self.selected_terminal_surface_client() else {
            return;
        };
        provider.scroll(
            if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                dux_core::pty::ScrollDirection::Up
            } else {
                dux_core::pty::ScrollDirection::Down
            },
            MOUSE_WHEEL_LINES,
        );
        // A wheel scroll enters and leaves scroll mode exactly as the keyboard
        // scroll keys do.
        self.note_user_scroll();
    }

    /// The OSC 8 address carried by the grid cell under a screen point, read from
    /// the last rendered snapshot; `None` when the cell has no link or links are off.
    pub(super) fn link_at_screen_point(&self, column: u16, row: u16) -> Option<&str> {
        // The snapshot must be this pane's: `snapshot_buf` keeps what was last
        // painted, so a pane without a live child still shows the previous agent's cells.
        let live = self.selected_terminal_surface_id();
        let snapshot = self.part_snapshots.get(self.focused_part());
        if live.is_none() || snapshot.last_id != live {
            return None;
        }
        self.selected_terminal_surface_client()?;
        let term_area = self.mouse_layout.focused_term?;
        let (col, row) = relative_point(term_area, column, row)?;
        let cell = snapshot.buf.cells.iter().find(|cell| {
            cell.row == row
                && col >= cell.col
                && col < cell.col + snapshot_cell_columns(cell.symbol.as_str())
        })?;
        let index = cell.link?;
        snapshot
            .buf
            .links
            .get(usize::from(index))
            .map(String::as_str)
    }

    /// Record a press dux took an interest in. Nothing opens here: the press
    /// decides, the release acts.
    pub(super) fn note_link_press(&mut self, decision: LinkPressDecision, mouse: MouseEvent) {
        // The second click of a double click selects a word, not a second visit
        // to the page; refused at press time on the cell, for both surfaces.
        let repeat = self.last_link_open.is_some_and(|(at, column, row)| {
            column == mouse.column && row == mouse.row && at.elapsed() <= DOUBLE_CLICK_THRESHOLD
        });
        if decision.suppress {
            self.focus = FocusPane::Center;
            // A withheld click is not half a double click either, so the record
            // is cleared before the next press can pair with it.
            self.last_mouse_click = None;
        }
        self.pending_link_click = Some(PendingLinkClick {
            // Only a left press can open a link, so that is the release to
            // withhold; the record still names it for the matching release.
            button: MouseButton::Left,
            surface: self.selected_terminal_surface_id(),
            part: self.focused_part(),
            uri: decision.uri,
            suppress: decision.suppress,
            open: decision.open && !repeat,
            column: mouse.column,
            row: mouse.row,
        });
    }

    /// Hand one address to the user's browser and remember where it came from,
    /// so the tail of a multi-click gesture cannot open it again.
    pub(super) fn open_link_from_grid(&mut self, uri: String, column: u16, row: u16) {
        self.last_link_open = Some((Instant::now(), column, row));
        let success = dux_core::status_text!["Opened ", n(&uri), " in your default browser."];
        self.open_url_in_browser(uri, success);
    }

    /// Drop pending-press bookkeeping wherever the press can no longer complete;
    /// the repeat-open guard goes too, since it means one link on one picture.
    pub(crate) fn retire_pending_link_click(&mut self) {
        self.pending_link_click = None;
        self.last_link_open = None;
        // The banner's press is stranded by the same events, so it retires here
        // rather than growing a lifecycle of its own.
        self.pending_pr_banner_press = None;
    }

    /// Begin forwarding a pressed mouse button to the windowed center child,
    /// returning whether it was forwarded; a modifier or failed gate leaves it to dux.
    pub(super) fn begin_center_mouse_forward(&mut self, mouse: MouseEvent) -> bool {
        if !mouse.modifiers.is_empty() {
            return false;
        }
        self.begin_center_mouse_forward_ignoring_modifiers(mouse)
    }

    /// The same forward minus the modifier gate: the Ctrl hatch's press is a plain
    /// click to the child, and a refused gate is still claimed by the caller.
    pub(super) fn begin_center_mouse_forward_ignoring_modifiers(
        &mut self,
        mouse: MouseEvent,
    ) -> bool {
        if !matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            || !matches!(self.center_mode, CenterMode::Agent)
            || self.macro_bar.is_some()
            || self.resize_mode
        {
            return false;
        }
        let MouseEventKind::Down(button) = mouse.kind else {
            return false;
        };
        let Some(term_area) = self.mouse_layout.focused_term else {
            return false;
        };
        if !contains_point(term_area, mouse.column, mouse.row) {
            return false;
        }
        if self.scroll_mode_active() {
            return false;
        }
        let Some(provider) = self.selected_terminal_surface_client() else {
            return false;
        };
        if !provider.has_mouse_mode() {
            return false;
        }
        // A second button pressed mid-drag: one slot carries one lifecycle, so
        // the in-flight button is released before the new one is armed.
        if self.center_mouse_forward.is_some() {
            self.finish_center_mouse_forward(mouse);
        }
        let cb = sgr_button_code(button);
        self.focus = FocusPane::Center;
        self.center_mouse_forward = Some(cb);
        self.write_center_mouse_report(cb, b'M', mouse.column, mouse.row);
        true
    }

    /// Mid-drag motion for a forwarded button, sent only when the child asked for
    /// motion reports and clamped to the pane edge as a real emulator does.
    pub(super) fn continue_center_mouse_forward(&mut self, mouse: MouseEvent) {
        let Some(cb) = self.center_mouse_forward else {
            return;
        };
        if !self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_drag_mode)
        {
            return;
        }
        // Bit 32 marks a motion report carrying the held button.
        self.write_center_mouse_report(cb + 32, b'M', mouse.column, mouse.row);
    }

    /// Release of a forwarded button, always delivered and clamped to the pane
    /// edge; a child that dropped mouse tracking mid-drag gets nothing.
    pub(super) fn finish_center_mouse_forward(&mut self, mouse: MouseEvent) {
        let Some(cb) = self.center_mouse_forward.take() else {
            return;
        };
        if !self
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            return;
        }
        self.write_center_mouse_report(cb, b'm', mouse.column, mouse.row);
    }

    /// Write one SGR mouse report to the focused center surface, clamped and
    /// rebased, stamping the pointer window so the repaint is not read as work.
    pub(super) fn write_center_mouse_report(
        &mut self,
        cb: u16,
        final_byte: u8,
        column: u16,
        row: u16,
    ) {
        let Some(term_area) = self.mouse_layout.focused_term else {
            return;
        };
        if term_area.width == 0 || term_area.height == 0 {
            return;
        }
        let column = column.clamp(term_area.x, term_area.x + term_area.width - 1);
        let row = row.clamp(term_area.y, term_area.y + term_area.height - 1);
        let screen_seq = format!(
            "\x1b[<{cb};{};{}{}",
            column + 1,
            row + 1,
            char::from(final_byte)
        )
        .into_bytes();
        let Some(translated) =
            crate::raw_input::translate_sgr_mouse(&screen_seq, term_area.x, term_area.y)
        else {
            return;
        };
        // A pointer report is a write: a device that may not type may not make
        // the child repaint either.
        if !self.write_into_focused_pty(&translated) {
            return;
        }
        if let Some(report) = dux_core::pty::decode_mouse_report(&translated)
            && let Some(id) = self.selected_terminal_surface_id()
        {
            self.engine.note_pty_pointer(&id, report);
        }
    }

    /// Handle a left-click on the agent tab strip, returning whether it landed on
    /// a tab; there is deliberately no add button, new tabs come from commands.
    pub(super) fn handle_agent_tab_strip_click(&mut self, column: u16, row: u16) -> bool {
        if let Some((tab_id, _)) = self
            .agent_tab_regions
            .iter()
            .find(|(_, rect)| contains_point(*rect, column, row))
            .map(|(id, rect)| (id.clone(), *rect))
        {
            if let Some(session_id) = self.selected_session().map(|s| s.id.clone()) {
                self.focus = FocusPane::Center;
                self.set_focused_tab(&session_id, &tab_id);
                // Selecting a tab is viewing; dragging one reorders the row.
                if self.agent_row_card().is_none() {
                    self.arm_tab_drag(&tab_id);
                }
            }
            return true;
        }
        false
    }

    // -- Terminal text selection helpers --
}

fn set_create_agent_request_custom_name(request: &mut CreateAgentRequest, name: String) {
    match request {
        CreateAgentRequest::NewProject { custom_name, .. }
        | CreateAgentRequest::ForkSession { custom_name, .. }
        | CreateAgentRequest::PullRequest { custom_name, .. }
        | CreateAgentRequest::ExistingManagedWorktree { custom_name, .. }
        | CreateAgentRequest::ForkExternalWorktree { custom_name, .. } => {
            *custom_name = Some(name);
        }
        // A standalone create resolves its title before dispatching, so its field
        // is a plain `title` rather than an optional custom name.
        CreateAgentRequest::Standalone { title, .. }
        | CreateAgentRequest::StandaloneInNewFolder { title, .. } => {
            *title = name;
        }
    }
}

/// What a completion key in the folder browser's path editor did.
enum CompletionKey {
    /// Moved the highlight among the candidates.
    Moved,
    /// Applied a candidate to the path.
    Applied,
    /// There were no candidates yet, so they must be looked up, and what to
    /// do once they land.
    NeedsCandidates(CompletionAnswer),
}

/// Flip the delete dialog's folder box, where it is offered.
fn toggle_folder_box(target: &mut crate::app::DeleteAgentTarget) {
    if let crate::app::DeleteAgentTarget::Folder {
        created: Some(folder_box),
        ..
    } = target
    {
        folder_box.delete = !folder_box.delete;
    }
}
#[cfg(test)]
mod tests {

    use dux_core::ids::{TabId, TabIdRef};
    use std::path::PathBuf;

    use super::{MouseTarget, PromptMouseTarget};
    use crate::app::DraggedDivider;
    use crate::app::components::{ButtonPressedTarget, PressedButton};
    use crate::app::input::{
        configure_focus, configure_project_text_input, cursor_from_single_line_position,
    };
    use crate::app::{ConfirmAnswer, ConfirmFocus};
    use crate::numeric::usize_to_u16_wrapping;
    use dux_core::worker::{NonDefaultBranchAction, ReviewCopyConsent};
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    use crate::app::test_support::*;
    use crate::app::{
        AgentLaunchKind, App, BranchWarningKind, CenterMode, ChangeAgentProviderMode,
        CloneProjectFocus, ConfigReloadFailedFocus, ConfigureFieldFocus, ConfirmKillRunningPrompt,
        ConfirmNonDefaultBranchFocus, CreateAgentBranchInspection, CreateAgentRequest,
        DeleteAgentFocus, FocusPane, FullscreenOverlay, InputTarget, KillRunningAction,
        KillRunningFocus, KillRunningFooterAction, KillRunningPrompt, KillableRuntimeKind,
        LeftItem, LeftRow, MacroBarState, MacroEditFocus, MacroEditState, NameNewAgentFocus,
        OverlayCheckbox, OverlayCheckboxId, OverlayMouseLayout, PickProjectWorktreePrompt,
        ProcessInfo, ProjectChooserIntent, ProjectWorktreeEntry, PromptState, PullTarget,
        RenameSessionFocus, ResourceKind, ResourceStats, RightSection, RuntimeTargetId,
        SearchableList, StartupCommandLogFocus, StartupCommandLogPrompt, TextInput, WorkerEvent,
    };
    use crate::app::{StartupLogViewer, pick_project_matches};
    use crate::app::{TermGridPos, TerminalSelection};
    use crate::clipboard::Clipboard;
    use crate::keybindings::{Action, BindingScope, RuntimeBindings};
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
    fn should_forward_wheel_matrix() {
        use super::should_forward_wheel;
        // None = auto: mouse reporting alone decides. An app that asks for
        // the mouse owns the wheel whether or not it took the alt screen.
        assert!(should_forward_wheel(None, super::MouseReporting::On));
        assert!(!should_forward_wheel(None, super::MouseReporting::Off));
        // Some(true) = always forward, regardless of live signals.
        assert!(should_forward_wheel(Some(true), super::MouseReporting::Off));
        assert!(should_forward_wheel(Some(true), super::MouseReporting::On));
        // Some(false) = never forward, even when the app asks for the mouse.
        assert!(!should_forward_wheel(
            Some(false),
            super::MouseReporting::On
        ));
        assert!(!should_forward_wheel(
            Some(false),
            super::MouseReporting::Off
        ));
    }

    #[test]
    fn should_forward_page_matrix() {
        use super::should_forward_page;
        // None = auto: page keys forward in the alt screen (no mouse needed).
        assert!(should_forward_page(
            None,
            dux_core::pty::ScreenBuffer::Alternate
        ));
        assert!(!should_forward_page(
            None,
            dux_core::pty::ScreenBuffer::Primary
        ));
        // Some(true) = always forward.
        assert!(should_forward_page(
            Some(true),
            dux_core::pty::ScreenBuffer::Primary
        ));
        assert!(should_forward_page(
            Some(true),
            dux_core::pty::ScreenBuffer::Alternate
        ));
        // Some(false) = never forward, even in the alt screen.
        assert!(!should_forward_page(
            Some(false),
            dux_core::pty::ScreenBuffer::Alternate
        ));
        assert!(!should_forward_page(
            Some(false),
            dux_core::pty::ScreenBuffer::Primary
        ));
    }

    fn set_remote_default(path: &std::path::Path, branch: &str) {
        run_git(
            path,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                "HEAD",
            ],
        );
        run_git(
            path,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                &format!("refs/remotes/origin/{branch}"),
            ],
        );
    }

    #[test]
    fn an_armed_but_unmoved_press_does_not_swallow_the_cancel_key() {
        let mut app = drag_test_app();
        app.agent_filter = Some(TextInput::with_text("s".to_string()));
        app.rebuild_left_items();
        let x = app.mouse_layout.left_list.x;

        // Pressed, never moved: this is a click in progress, not a drag, so the
        // cancel key belongs to whatever it normally closes.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        assert!(app.row_drag.is_some(), "the press armed a gesture");

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("key handled");

        assert!(app.row_drag.is_none(), "the keystroke still retires it");
        assert!(
            app.agent_filter.is_none(),
            "the cancel key reached its normal target",
        );
    }

    #[test]
    fn a_moved_gesture_swallows_the_cancel_key() {
        let mut app = drag_test_app();
        app.agent_filter = Some(TextInput::with_text("s".to_string()));
        app.rebuild_left_items();
        let x = app.mouse_layout.left_list.x;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            left_row_y(&app, 0),
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x,
            left_row_y(&app, 1),
        ));

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("key handled");

        assert!(app.row_drag.is_none(), "the drag is cancelled");
        assert!(
            app.agent_filter.is_some(),
            "cancelling a live drag does nothing else",
        );
    }

    #[test]
    fn leaving_the_sidebar_entirely_promotes_the_gesture() {
        let mut app = drag_test_app();

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            app.mouse_layout.left_list.x,
            left_row_y(&app, 0),
        ));
        let center = app.mouse_layout.center;
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            center.x + 2,
            center.y + 2,
        ));

        let drag = app.row_drag.as_ref().expect("gesture still live");
        assert!(
            drag.promoted,
            "the pointer left the row in a direction with no rows"
        );
        assert_eq!(drag.hover, None);
    }

    #[test]
    fn prompt_hit_testing_preserves_overlapping_control_precedence() {
        let mut app = test_app(default_bindings());
        let hit = Rect::new(10, 10, 5, 3);
        let checkbox = OverlayCheckbox {
            id: OverlayCheckboxId::DeleteAgentWorktree,
            rect: hit,
        };

        app.overlay_layout.active = OverlayMouseLayout::ConfirmDeleteAgent {
            branch_checkbox: None,
            other_branches_checkbox: None,
            cancel_button: hit,
            delete_button: hit,
            checkbox: Some(checkbox),
        };
        assert_eq!(
            app.prompt_mouse_target(11, 11),
            Some(PromptMouseTarget::Checkbox(
                OverlayCheckboxId::DeleteAgentWorktree
            ))
        );

        app.overlay_layout.active = OverlayMouseLayout::ConfirmNonDefaultBranch {
            cancel_button: hit,
            add_button: hit,
            checkbox: Some(OverlayCheckbox {
                id: OverlayCheckboxId::NonDefaultBranchCheckoutDefault,
                rect: hit,
            }),
        };
        assert_eq!(
            app.prompt_mouse_target(11, 11),
            Some(PromptMouseTarget::ConfirmNonDefaultBranchCancel)
        );

        app.overlay_layout.active = OverlayMouseLayout::EditMacros {
            name_input: hit,
            text_input: hit,
            surface_options: [hit; 3],
            cancel_button: hit,
            save_button: hit,
        };
        assert_eq!(
            app.prompt_mouse_target(11, 11),
            Some(PromptMouseTarget::MacroNameInput)
        );
    }

    #[test]
    fn main_mouse_target_preserves_surface_precedence_and_fullscreen_isolation() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);

        assert_eq!(app.mouse_target(2, 1), Some(MouseTarget::LeftRow(0)));

        let overlap = Rect::new(40, 4, 8, 4);
        app.mouse_layout.left_list = Rect::default();
        app.mouse_layout.left = Rect::default();
        app.mouse_layout.unstaged_list = Some(overlap);
        app.mouse_layout.staged_list = Some(overlap);
        app.mouse_layout.commit_area = Some(overlap);
        app.mouse_layout.commit_text_area = Some(overlap);
        app.mouse_layout.right = overlap;
        app.mouse_layout.center = overlap;
        app.engine
            .unstaged_files
            .push(changed_file("unstaged.txt", "M", 1, 0));
        app.engine
            .staged_files
            .push(changed_file("staged.txt", "M", 1, 0));
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::UnstagedFile(Some(0)))
        );
        app.mouse_layout.unstaged_list = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::StagedFile(Some(0)))
        );
        app.mouse_layout.staged_list = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::CommitText)
        );
        app.mouse_layout.commit_text_area = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::CommitChrome)
        );
        app.mouse_layout.commit_area = None;
        assert_eq!(
            app.mouse_target(overlap.x, overlap.y),
            Some(MouseTarget::FilesPane)
        );

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app.mouse_layout.focused_term = Some(Rect::new(60, 5, 5, 5));
        assert_eq!(app.mouse_target(61, 6), Some(MouseTarget::Center));
        assert_eq!(app.mouse_target(overlap.x, overlap.y), None);
    }

    #[test]
    fn out_of_range_macro_surface_click_moves_focus_without_changing_value() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);
        let before = macro_edit(&app).surface;

        assert!(!app.dispatch_prompt_target_action(
            PromptMouseTarget::MacroSurfaceOption(usize::MAX),
            mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
        ));

        assert_eq!(macro_focus(&app), MacroEditFocus::Surface);
        assert_eq!(macro_edit(&app).surface, before);
    }

    #[test]
    #[should_panic(expected = "timed out waiting for a condition that never holds")]
    fn drain_until_panics_naming_what_it_waited_for_on_timeout() {
        let mut app = test_app(default_bindings());
        drain_until_with_timeout(
            &mut app,
            "a condition that never holds",
            std::time::Duration::from_millis(20),
            |_| false,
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

    /// A long, multi-line error must be reachable with the keyboard, and the
    /// scroll keys must not fire the dialog's buttons on the way. Both error
    /// dialogs share the handler, so both are checked.
    #[test]
    fn the_error_dialogs_scroll_their_message_without_dismissing_themselves() {
        let long = (0..40)
            .map(|i| format!("error detail line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        for which in 0..2 {
            let mut app = test_app(default_bindings());
            app.prompt = if which == 0 {
                PromptState::ConfigReloadFailed {
                    error: long.clone(),
                    recover_old_config: false,
                    focus: ConfigReloadFailedFocus::Close,
                    scroll: 0,
                }
            } else {
                PromptState::AddProjectFailed {
                    message: long.clone().into(),
                    return_prompt: Box::new(PromptState::None),
                    scroll: 0,
                }
            };
            // What the renderer would have recorded for a 40-line message in a
            // 12-row pane.
            app.last_error_dialog_lines = 44;
            app.last_error_dialog_height = 12;

            let scroll_of = |app: &App| match &app.prompt {
                PromptState::ConfigReloadFailed { scroll, .. }
                | PromptState::AddProjectFailed { scroll, .. } => *scroll,
                other => panic!("the dialog dismissed itself: {other:?}"),
            };

            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .expect("scroll down one line");
            assert_eq!(scroll_of(&app), 1);
            app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE))
                .expect("scroll down a page");
            assert_eq!(scroll_of(&app), 13);
            app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE))
                .expect("scroll to the bottom");
            assert_eq!(
                scroll_of(&app),
                32,
                "End must reach the last row of the message, not overshoot it"
            );
            app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE))
                .expect("scroll back to the top");
            assert_eq!(scroll_of(&app), 0);

            // The checkbox (config reload) and the buttons still work: a scroll
            // key must not have consumed Space or Enter.
            if which == 0 {
                app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
                    .expect("move focus");
                assert!(matches!(app.prompt, PromptState::ConfigReloadFailed { .. }));
            }
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
                .expect("dismiss");
            assert!(
                matches!(app.prompt, PromptState::None),
                "Esc must still dismiss the dialog"
            );
        }
    }

    fn install_confirm_delete_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmDeleteAgent {
            branch_checkbox: None,
            other_branches_checkbox: None,
            cancel_button: Rect::new(34, 10, 16, 3),
            delete_button: Rect::new(52, 10, 16, 3),
            checkbox: Some(OverlayCheckbox {
                id: OverlayCheckboxId::DeleteAgentWorktree,
                rect: Rect::new(24, 7, 44, 1),
            }),
        };
    }

    fn install_confirm_quit_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmQuit {
            cancel_button: Rect::new(34, 10, 16, 3),
            quit_button: Rect::new(52, 10, 16, 3),
        };
    }

    fn install_confirm_kill_running_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmKillRunning {
            cancel_button: Rect::new(34, 10, 16, 3),
            kill_button: Rect::new(52, 10, 16, 3),
        };
    }

    fn install_confirm_discard_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::ConfirmDiscardFile {
            cancel_button: Rect::new(34, 10, 16, 3),
            discard_button: Rect::new(52, 10, 16, 3),
        };
    }

    fn install_name_new_agent_overlay(app: &mut App) {
        app.overlay_layout.active = OverlayMouseLayout::NameNewAgent {
            input: Rect::new(24, 10, 30, 1),
            checkbox: Some(OverlayCheckbox {
                id: OverlayCheckboxId::NameNewAgentRandomizedPetName,
                rect: Rect::new(24, 12, 34, 2),
            }),
            copy_checkbox: None,
            review_copy_checkbox: None,
        };
    }

    #[test]
    fn prompt_family_keyboard_routes_preserve_each_modal_domain() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };
        tap(&mut app, KeyCode::Tab);
        assert!(matches!(
            app.prompt,
            PromptState::ConfirmQuit {
                focus: ConfirmFocus::Confirm,
                ..
            }
        ));

        let mut app = browse_projects_app();
        if let PromptState::BrowseProjects {
            editing_path,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &mut app.prompt
        {
            *editing_path = true;
            path_input.set_text("/tmp/demo".to_string());
            tab_completions.push("/tmp/demo-one".to_string());
            *tab_index = 1;
        }
        tap(&mut app, KeyCode::Esc);
        let PromptState::BrowseProjects {
            editing_path,
            path_input,
            tab_completions,
            tab_index,
            ..
        } = &app.prompt
        else {
            panic!("expected project browser");
        };
        assert!(!editing_path);
        assert!(path_input.is_empty());
        assert_eq!(tab_completions, &Vec::<String>::new());
        assert_eq!(*tab_index, 0);

        let mut app = test_app(default_bindings());
        let mut prompt = startup_command_logs_prompt();
        prompt.focus = StartupCommandLogFocus::Close;
        app.prompt = PromptState::StartupCommandLogs(prompt);
        tap(&mut app, KeyCode::Char(' '));
        assert!(matches!(app.prompt, PromptState::None));
        assert!(app.startup_log_selection.is_none());
    }

    fn clipboard_fail(_: &str) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("linux clipboard unavailable"))
    }

    #[test]
    fn project_pull_completion_clears_in_flight_guard() {
        let mut app = test_app(default_bindings());
        let repo_path = app.engine.projects[0].path.clone();
        app.engine.mark_in_flight(InFlightKey::ProjectFolder {
            path: repo_path.clone(),
            action: dux_core::engine::ProjectFolderAction::Pull,
        });

        app.engine
            .worker_tx
            .send(WorkerEvent::PullCompleted {
                repo_path: repo_path.clone(),
                target: PullTarget::Project {
                    project_id: app.engine.projects[0].id.clone(),
                    project_name: app.engine.projects[0].name.clone(),
                    leading_branch: app.engine.projects[0].leading_branch.clone(),
                },
                result: Ok(dux_core::worker::PullOutcome::Pulled {
                    current_branch: Some("feature/demo".to_string()),
                    default_warning: None,
                }),
                status: dux_core::engine::ResolvedFinal::new(
                    format!("pull-project:{}", app.engine.projects[0].id),
                    dux_core::engine::Final::info(format!(
                        "Refreshed project \"{}\". Local branch is up to date with remote.",
                        app.engine.projects[0].name
                    )),
                ),
            })
            .expect("queue worker event");

        app.drain_events();

        assert_eq!(app.engine.project_folder_action(&repo_path), None);
        assert_eq!(app.engine.projects[0].current_branch, "feature/demo");
        assert_eq!(
            app.engine.projects[0].branch_status,
            ProjectBranchStatus::NotLeading
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
    }

    /// Opening a DIFF is a git read, and it goes through the same folder gate.
    /// Ungated it is worse than broken: the base version of every file comes
    /// back empty in a folder with no repository, which the diff renders as a
    /// fully added file.
    #[test]
    fn opening_a_diff_refuses_a_folder_with_no_repository_in_its_own_words() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::write(folder.path().join("notes.md"), "hello\n").expect("a file to diff");
        let mut app = test_app(default_bindings());
        select_standalone_agent(&mut app, folder.path());
        app.engine.folder_repo_statuses.insert(
            app.engine.sessions[0].id.clone(),
            dux_core::git::FolderRepoStatus::NoRepo,
        );
        app.engine.unstaged_files = vec![changed_file("notes.md", "M", 1, 0)];
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        app.open_diff_for_selected_file();

        assert!(
            !matches!(app.center_mode, CenterMode::Diff { .. }),
            "no diff is opened for a folder git cannot answer for"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("no git repository"),
            "got {}",
            app.status.text()
        );
    }

    /// Opening a diff must not compute it. Everything expensive rides a worker,
    /// so the call returns with the pane switched, empty, and a request in
    /// flight; the lines arrive on a later tick.
    #[test]
    fn opening_a_diff_returns_before_the_diff_is_computed() {
        let repo = tempfile::tempdir().expect("repo");
        let mut app = test_app(default_bindings());
        select_a_modified_file_in_a_repo(&mut app, repo.path());

        app.open_diff_for_selected_file();

        let CenterMode::Diff { ref lines, .. } = app.center_mode else {
            panic!("the pane switched to the diff view");
        };
        assert!(
            lines.is_empty(),
            "nothing is rendered until the worker answers"
        );
        let pending = app.pending_diff.as_ref().expect("a request is in flight");
        assert_eq!(pending.key.rel_path, "notes.md");

        // The worker's answer fills the pane on a later drain.
        let answer = pending
            .rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker answers");
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(answer).expect("hand it back for the drain");
        app.pending_diff.as_mut().expect("pending").rx = rx;
        app.drain_pending_diff();

        let CenterMode::Diff { ref lines, .. } = app.center_mode else {
            panic!("still the diff view");
        };
        assert!(
            lines.iter().any(|line| line.to_string().contains("+world")),
            "the computed diff landed"
        );
        assert!(app.pending_diff.is_none(), "the request is retired");
    }

    /// A diff of a big file can easily outlast the user's interest in it. An
    /// answer whose request is no longer the pending one is dropped: painting
    /// it would show one file's diff under another file's name.
    #[test]
    fn a_superseded_diff_answer_is_dropped() {
        let repo = tempfile::tempdir().expect("repo");
        let mut app = test_app(default_bindings());
        select_a_modified_file_in_a_repo(&mut app, repo.path());

        app.open_diff_for_selected_file();
        let stale_key = app.pending_diff.as_ref().expect("pending").key.clone();
        let real_answer = app
            .pending_diff
            .as_ref()
            .expect("pending")
            .rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker answers");
        assert_eq!(real_answer.key, stale_key);

        // The user asked again (a line-numbers toggle, say) before the first
        // answer was drained, so the pending key moved on.
        app.view_prefs.show_diff_line_numbers = !app.view_prefs.show_diff_line_numbers;
        app.refresh_current_diff();
        let live_key = app.pending_diff.as_ref().expect("pending").key.clone();
        assert_ne!(live_key, stale_key);

        // Deliver the stale answer on the live channel.
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(real_answer).expect("send the stale answer");
        app.pending_diff.as_mut().expect("pending").rx = rx;
        app.drain_pending_diff();

        let CenterMode::Diff { ref lines, .. } = app.center_mode else {
            panic!("still the diff view");
        };
        assert!(
            lines.is_empty(),
            "the superseded answer never reaches the pane"
        );
    }

    #[test]
    fn rename_session_prompt_accepts_text_before_agent_input() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        app.input_target = InputTarget::Agent;

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession { input, .. } => {
                assert_eq!(input.text, "agentx");
                assert_eq!(input.cursor, 6);
            }
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    #[test]
    fn rename_session_text_ignores_printable_close_overlay_binding() {
        let mut app = test_app(bindings_with_overrides(&[(Action::CloseOverlay, &["x"])]));
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession { input, .. } => {
                assert_eq!(input.text, "agentx");
                assert_eq!(input.cursor, 6);
            }
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    #[test]
    fn rename_session_uses_custom_dialog_confirm_binding() {
        let mut app = test_app(bindings_with_overrides(&[(Action::Confirm, &["tab"])]));
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent-label".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine.sessions[0].title.as_deref(),
            Some("agent-label"),
            "custom confirm binding should apply the rename"
        );
    }

    /// Confirming the branch's own name with the branch box unticked leaves no
    /// custom title behind, in memory or in the database, so the label keeps
    /// following the branch.
    #[test]
    fn renaming_to_the_branch_name_stores_no_title() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0])
            .unwrap();
        let branch = app.engine.sessions[0]
            .branch_name()
            .expect("a managed agent")
            .to_string();
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text(branch.clone()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.sessions[0].title, None);
        assert_eq!(app.engine.sessions[0].display_label(), branch);
        let stored = app.engine.session_store.load_sessions().unwrap();
        assert_eq!(stored[0].title, None, "persisted");
    }

    #[test]
    fn open_rename_session_clears_interactive_target() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.open_rename_session();

        assert!(matches!(app.prompt, PromptState::RenameSession { .. }));
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn open_agent_info_with_selection_opens_prompt() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let shown =
            |number, title| crate::app::test_support::found_pr("o/r", number, PrState::Open, title);
        let mut hidden = shown(9, "Hidden away");
        hidden.hidden = true;
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![shown(12, "First shown"), shown(11, "Second shown"), hidden],
        );

        app.open_agent_info();

        let PromptState::AgentInfo(info) = &app.prompt else {
            panic!("{:?}", app.prompt);
        };
        let text: Vec<&str> = info.lines.iter().map(|(l, _)| l.as_str()).collect();
        assert!(text.iter().any(|l| l.ends_with("First shown")), "{text:?}");
        assert!(text.iter().any(|l| l.ends_with("Second shown")), "{text:?}");
        assert!(!text.iter().any(|l| l.contains("Hidden away")), "{text:?}");
        // Opening the read-only modal drops any interactive/fullscreen surface.
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn open_agent_info_without_selection_sets_error() {
        let mut app = test_app(default_bindings());
        // Point selection at the project header row (index 0), not a session.
        app.selected_left = 0;
        assert!(app.selected_session().is_none());

        app.open_agent_info();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("No agent session selected"));
    }

    /// A rename with nothing selected says what to do next, in the words the
    /// agent info refusal uses.
    #[test]
    fn open_rename_session_without_selection_says_what_to_select() {
        let mut app = test_app(default_bindings());
        app.selected_left = 0;
        assert!(app.selected_session().is_none());

        app.open_rename_session();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.status.text(),
            "No agent session selected. Select an agent to rename it."
        );
    }

    #[test]
    fn agent_info_prompt_mouse_close_dismisses() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.open_agent_info();

        // Render once so the overlay layout (the Close button rect) is populated.
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let OverlayMouseLayout::AgentInfo { close_button } = app.overlay_layout.active else {
            panic!("expected AgentInfo overlay layout after render");
        };
        let cx = close_button.x + close_button.width / 2;
        let cy = close_button.y + close_button.height / 2;

        // A full click (Down then Up) on the Close button dismisses the modal.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx, cy));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), cx, cy));

        assert!(matches!(app.prompt, PromptState::None));
    }

    // ── The dual-mode configure modals: engage, commit, abandon ─────────────
    //
    // The three `Configure*` modals hold a full-text field, so Enter is content
    // once the field is engaged and cannot also be "submit". These tests pin the
    // replacement contract: the confirm key ENGAGES the field, typing alone does
    // not, and the modal still has a reachable way to both commit and abandon.

    /// One of the three configure modals, in the state opening it produces.
    fn configure_prompt(which: &str, project_id: &str, text: &str) -> PromptState {
        let field = |lines: usize| TextInput::with_text(text.to_string()).with_multiline(lines);
        match which {
            "ConfigureStartupCommand" => PromptState::ConfigureStartupCommand {
                return_to: None,
                project_id: project_id.to_string(),
                project_name: "demo".to_string(),
                input: field(6),
                focus: ConfigureFieldFocus::Input,
            },
            "ConfigureProjectEnv" => PromptState::ConfigureProjectEnv {
                return_to: None,
                project_id: project_id.to_string(),
                project_name: "demo".to_string(),
                opened: std::collections::BTreeMap::new(),
                input: field(8),
                focus: ConfigureFieldFocus::Input,
            },
            "ConfigureGlobalEnv" => PromptState::ConfigureGlobalEnv {
                project_name: "All projects".to_string(),
                input: field(8),
                focus: ConfigureFieldFocus::Input,
            },
            other => panic!("unknown configure modal {other}"),
        }
    }

    const CONFIGURE_MODALS: [&str; 3] = [
        "ConfigureStartupCommand",
        "ConfigureProjectEnv",
        "ConfigureGlobalEnv",
    ];

    /// The body text every configure modal is seeded with, chosen so it parses
    /// as a valid environment block AND as a startup command.
    const CONFIGURE_BODY: &str = "KEY=value";

    /// Whether the modal attempted to write anything. The three modals persist
    /// through different paths, so the observation differs per modal; what the
    /// reachability test cares about is only "did a write happen".
    fn configure_wrote(app: &App, which: &str) -> bool {
        match which {
            "ConfigureGlobalEnv" => !app.engine.config.env.is_empty(),
            _ => !app.pending_persist_ops.is_empty(),
        }
    }

    #[test]
    fn configure_modal_confirm_engages_the_field_instead_of_saving() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            app.handle_key(key(KeyCode::Enter)).expect("confirm key");

            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: the confirm key must ENGAGE the full-text field"
            );
            assert!(
                !matches!(app.prompt, PromptState::None),
                "{which}: engaging must leave the modal open"
            );
            assert!(
                !configure_wrote(&app, which),
                "{which}: engaging must not write anything"
            );
        }
    }

    #[test]
    fn configure_modal_typing_alone_does_not_engage_the_field() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            // `x` is not the engage binding, so it must be dropped: an unengaged
            // full-text field takes no keystrokes.
            app.handle_key(key(KeyCode::Char('x'))).expect("plain key");

            assert_eq!(
                app.input_target,
                InputTarget::None,
                "{which}: a plain character must not auto-engage the field"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|input| input.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: a plain character must not reach an unengaged field"
            );
        }
    }

    #[test]
    fn configure_modal_engage_binding_still_engages_the_field() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            let engage = app
                .bindings
                .first_key_reaching(Action::EngageCommitInput, |_| true)
                .expect("an engage binding");
            app.handle_key(press(engage)).expect("engage");

            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: the engage binding must engage the field"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|input| input.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: engaging must not type the engage key into the body"
            );
        }
    }

    /// The no-stuck-state property. From the state the modal OPENS in, moving
    /// focus and confirming must be able to reach BOTH outcomes: a commit and an
    /// abandon. The search is bounded and order-free on purpose, so it pins the
    /// property rather than one particular focus order.
    #[test]
    fn configure_modal_can_reach_both_a_commit_and_an_abandon() {
        for which in CONFIGURE_MODALS {
            let mut committed = false;
            let mut abandoned = false;
            for moves in 0..6 {
                let mut app = test_app(default_bindings());
                let project_id = app.engine.projects[0].id.clone();
                app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
                app.input_target = InputTarget::None;

                for _ in 0..moves {
                    app.handle_key(key(KeyCode::Tab)).expect("move focus");
                }
                app.handle_key(key(KeyCode::Enter)).expect("confirm");

                let closed = matches!(app.prompt, PromptState::None);
                let wrote = configure_wrote(&app, which);
                committed |= closed && wrote;
                abandoned |= closed && !wrote;
            }
            assert!(
                committed,
                "{which}: no reachable path commits the modal, so the user is stuck"
            );
            assert!(
                abandoned,
                "{which}: no reachable path abandons the modal without writing"
            );
        }
    }

    #[test]
    fn configure_modal_escape_from_the_unengaged_state_abandons_without_writing() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            app.input_target = InputTarget::None;

            app.handle_key(key(KeyCode::Esc)).expect("escape");

            assert!(
                matches!(app.prompt, PromptState::None),
                "{which}: Escape closes the modal"
            );
            assert!(!configure_wrote(&app, which), "{which}: Escape never saves");
        }
    }

    /// Render a real frame so the configure modal publishes its true hit rects.
    fn configure_modal_rects(app: &mut App) -> (Rect, Rect, Rect) {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        match app.overlay_layout.active {
            OverlayMouseLayout::ConfigureStartupCommand {
                input,
                cancel_button,
                save_button,
            } => (input, cancel_button, save_button),
            other => panic!("expected the configure modal layout, got {other:?}"),
        }
    }

    #[test]
    fn configure_modal_click_on_a_wrapped_row_lands_on_that_row() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "");
            let (input, _, _) = configure_modal_rects(&mut app);
            let first = "x".repeat(usize::from(input.width) + 10);
            app.prompt = configure_prompt(which, &project_id, &format!("{first}\nsecond"));
            configure_modal_rects(&mut app);

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                input.x + 3,
                input.y + 1,
            ));

            let cursor = configure_project_text_input(&app.prompt).map(|field| field.cursor);
            assert_eq!(
                cursor,
                Some(usize::from(input.width) + 3),
                "{which}: the second row on screen is the wrapped tail of the first line"
            );
        }
    }

    #[test]
    fn configure_modal_clicking_save_commits_and_clicking_cancel_abandons() {
        for which in CONFIGURE_MODALS {
            // Save.
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            let (_, _, save) = configure_modal_rects(&mut app);
            let (x, y) = (save.x + save.width / 2, save.y + save.height / 2);
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
            assert!(
                matches!(app.prompt, PromptState::None),
                "{which}: clicking Save closes the modal"
            );
            assert!(
                configure_wrote(&app, which),
                "{which}: clicking Save must commit"
            );

            // Cancel.
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            let (_, cancel, _) = configure_modal_rects(&mut app);
            let (x, y) = (cancel.x + cancel.width / 2, cancel.y + cancel.height / 2);
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
            assert!(
                matches!(app.prompt, PromptState::None),
                "{which}: clicking Cancel closes the modal"
            );
            assert!(
                !configure_wrote(&app, which),
                "{which}: clicking Cancel must write nothing"
            );
        }
    }

    #[test]
    fn configure_modal_double_clicking_the_field_engages_it() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "one\ntwo\nthree");
            let (input, _, _) = configure_modal_rects(&mut app);
            let (x, y) = (input.x + 2, input.y + 1);

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            assert_eq!(
                app.input_target,
                InputTarget::None,
                "{which}: one click only places the caret"
            );

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: a double click engages the field"
            );
        }
    }

    /// A click on the body must MOVE FOCUS onto the body, not merely place the
    /// caret in it. `modal::click_target` states the two-step contract, focus
    /// then act, and skipping the first step strands the visible focus ring on
    /// whichever control last had it. With focus left behind on Cancel, the very
    /// next confirm key abandons the modal and throws the typing away.
    #[test]
    fn configure_modal_clicking_the_field_moves_focus_to_it() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "one\ntwo\nthree");
            app.focus_configure_control(ConfigureFieldFocus::Cancel);
            let (input, _, _) = configure_modal_rects(&mut app);

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                input.x + 2,
                input.y + 1,
            ));

            assert_eq!(
                configure_focus(&app.prompt),
                Some(ConfigureFieldFocus::Input),
                "{which}: clicking the body must move focus onto it"
            );
        }
    }

    /// The text-loss journey end to end: click into the body from a button,
    /// engage, type, leave edit mode, confirm. Every step must keep the typing
    /// and keep the modal open.
    #[test]
    fn configure_modal_text_typed_after_a_click_is_not_discarded_by_confirm() {
        for which in CONFIGURE_MODALS {
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, "");
            app.focus_configure_control(ConfigureFieldFocus::Cancel);
            let (input, _, _) = configure_modal_rects(&mut app);
            let (x, y) = (input.x + 1, input.y);

            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
            assert_eq!(
                app.input_target,
                InputTarget::StartupCommand,
                "{which}: the double click engages the field"
            );
            for ch in CONFIGURE_BODY.chars() {
                app.handle_key(key(KeyCode::Char(ch))).expect("type");
            }

            // Leave edit mode. The modal stays open, and focus stays on the body.
            app.handle_key(key(KeyCode::Esc)).expect("exit edit mode");
            assert_eq!(
                configure_focus(&app.prompt),
                Some(ConfigureFieldFocus::Input),
                "{which}: leaving edit mode keeps focus on the field"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: the typed text is still in the field"
            );

            // The confirm key acts on the FOCUSED control, which is the body, so
            // it re-engages rather than running a button the user never focused.
            app.handle_key(key(KeyCode::Enter)).expect("confirm");
            assert!(
                !matches!(app.prompt, PromptState::None),
                "{which}: confirm on the body must not close the modal"
            );
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                Some(CONFIGURE_BODY),
                "{which}: the typed text survives the confirm key"
            );
        }
    }

    #[test]
    fn rename_title_only_does_not_change_branch_name() {
        let mut app = test_app(default_bindings());
        let original_branch = app.engine.sessions[0]
            .branch_name()
            .expect("managed test session")
            .to_string();

        app.apply_rename_session(
            "session-1",
            "new-title",
            dux_core::engine::BranchRename::NameOnly,
        );

        assert_eq!(
            app.engine.sessions[0].title.as_deref(),
            Some("new-title"),
            "title should be updated"
        );
        assert_eq!(
            app.engine.sessions[0]
                .branch_name()
                .expect("managed test session"),
            original_branch,
            "branch_name should remain unchanged when rename_branch is false"
        );
    }

    #[test]
    fn rename_tab_cycles_focus_and_only_space_flips_the_checkbox() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("test".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        // Tab moves focus onto the checkbox, leaving its value alone.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert_eq!(*focus, RenameSessionFocus::RenameBranchCheckbox);
                assert!(*rename_branch, "Tab must not change the value");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        // Space acts on the focused control.
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                input,
                focus,
                ..
            } => {
                assert!(!*rename_branch, "Space should toggle the focused checkbox");
                assert_eq!(*focus, RenameSessionFocus::RenameBranchCheckbox);
                assert_eq!(input.text, "test", "Space must not reach the name field");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        // Tab again returns focus to the field, still without touching it.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert_eq!(*focus, RenameSessionFocus::Input);
                assert!(!*rename_branch, "the second Tab must not change the value");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_space_types_into_the_field_when_it_has_focus() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("a".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert!(
                    *rename_branch,
                    "Space in the field must not touch the checkbox"
                );
                assert_eq!(
                    input.text.chars().count(),
                    2,
                    "Space should have typed into the field, got {:?}",
                    input.text
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_shift_tab_moves_focus_backwards_without_changing_the_checkbox() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("test".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert_eq!(*focus, RenameSessionFocus::RenameBranchCheckbox);
                assert!(*rename_branch, "Shift-Tab must not change the value");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_movement_keys_navigate_while_the_checkbox_has_focus() {
        // `h`/`l` and the horizontal arrows belong to the field only while the
        // field has focus. On the checkbox there is no caret to move, so they
        // navigate back to the field and never change the value.
        for code in [
            KeyCode::Char('h'),
            KeyCode::Char('l'),
            KeyCode::Left,
            KeyCode::Right,
        ] {
            let mut app = test_app(default_bindings());
            app.prompt = PromptState::RenameSession {
                session_id: "session-1".to_string(),
                input: TextInput::with_text("agent".to_string()),
                rename_branch: true,
                focus: RenameSessionFocus::RenameBranchCheckbox,
                branch_named: true,
                open_pr: None,
                pushed: false,
            };

            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap();

            match &app.prompt {
                PromptState::RenameSession {
                    input,
                    rename_branch,
                    focus,
                    ..
                } => {
                    assert_eq!(
                        *focus,
                        RenameSessionFocus::Input,
                        "{code:?} should navigate off the checkbox"
                    );
                    assert!(*rename_branch, "{code:?} must not change the value");
                    assert_eq!(input.text, "agent", "{code:?} must not edit the field");
                }
                other => panic!("expected RenameSession, got {other:?}"),
            }
        }
    }

    #[test]
    fn rename_checkbox_click_toggles_it_and_moves_focus_there() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        install_rename_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 26, 12));

        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                focus,
                ..
            } => {
                assert!(*rename_branch, "a click should toggle the checkbox");
                assert_eq!(
                    *focus,
                    RenameSessionFocus::RenameBranchCheckbox,
                    "a click should move focus onto what it acted on"
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        // Clicking back into the field returns focus to it.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 26, 10));

        match &app.prompt {
            PromptState::RenameSession { focus, .. } => {
                assert_eq!(*focus, RenameSessionFocus::Input);
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_arrows_move_the_caret_and_leave_the_checkbox_alone() {
        // Left/Right are part of the shared ToggleSelection key set, but this
        // modal owns a single-line text field: the arrows must reach it.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("agent".to_string()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert_eq!(input.cursor, 4, "Left should move the caret one char back");
                assert!(
                    *rename_branch,
                    "Left must not toggle the rename-branch checkbox"
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert_eq!(input.cursor, 5, "Right should move the caret forward");
                assert!(
                    *rename_branch,
                    "Right must not toggle the rename-branch checkbox"
                );
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    #[test]
    fn rename_h_and_l_still_type_into_the_field() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text(String::new()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        for c in ['h', 'l'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }

        match &app.prompt {
            PromptState::RenameSession {
                input,
                rename_branch,
                ..
            } => {
                assert_eq!(input.text, "hl");
                assert!(*rename_branch, "typing must not touch the checkbox");
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    /// The dialog opens with the branch box UNTICKED, the field holding the
    /// custom name (empty when there is none) and the branch name as the
    /// placeholder an empty name falls back to.
    #[test]
    fn open_rename_session_starts_unticked_with_the_custom_name() {
        let mut app = test_app(default_bindings());

        app.open_rename_session();
        match &app.prompt {
            PromptState::RenameSession {
                rename_branch,
                input,
                ..
            } => {
                assert!(!*rename_branch, "the branch box starts unticked");
                assert_eq!(input.text, "", "no custom name, so nothing to edit");
                assert_eq!(input.placeholder(), Some("agent-branch"));
            }
            other => panic!("expected RenameSession, got {other:?}"),
        }

        app.engine.sessions[0].title = Some("shiny".to_string());
        app.open_rename_session();
        match &app.prompt {
            PromptState::RenameSession { input, .. } => assert_eq!(input.text, "shiny"),
            other => panic!("expected RenameSession, got {other:?}"),
        }
    }

    /// An empty name confirms as a reset: the custom name is cleared and the
    /// label is the branch name again.
    #[test]
    fn an_empty_rename_resets_the_label_to_the_branch() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.open_rename_session();
        if let PromptState::RenameSession { input, .. } = &mut app.prompt {
            *input = TextInput::with_text(String::new());
        }

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None), "the dialog closed");
        assert_eq!(app.engine.sessions[0].title, None);
        assert_eq!(app.engine.sessions[0].display_label(), "agent-branch");
        assert!(
            app.status.text().contains("branch name \"agent-branch\""),
            "the status names what the label fell back to: {}",
            app.status.text()
        );
    }

    /// With the branch box ticked an empty name cannot confirm: the dialog
    /// stays up and the status line says why, and nothing is renamed.
    #[test]
    fn an_empty_name_with_the_branch_box_ticked_keeps_the_dialog_open() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text(String::new()),
            rename_branch: true,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(
            matches!(app.prompt, PromptState::RenameSession { .. }),
            "the dialog stays open"
        );
        assert_eq!(
            app.status.text(),
            dux_core::engine::branch_rename_refusal(
                &dux_core::engine::BranchRenameRejection::EmptyName
            )
        );
        assert_eq!(app.engine.sessions[0].title.as_deref(), Some("shiny"));
    }

    /// An empty name cannot confirm a new agent either: the dialog stays up
    /// with the request, the pet-name setting, the copy-changes choice and the
    /// answered review-copy question, and the status line says what is wrong.
    #[test]
    fn an_empty_create_agent_name_keeps_the_dialog_and_what_was_entered() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::ForkSession {
                project: app.engine.projects[0].clone(),
                source_session: Box::new(app.engine.sessions[0].clone()),
                source_label: "agent-branch".to_string(),
                custom_name: None,
            },
            input: TextInput::with_text(String::new()),
            randomize_name: true,
            randomized_name: Some("pet-name".to_string()),
            copy_changes: true,
            review_copy: Some(crate::app::ReviewCopyQuestion {
                warned: "diverged:pr-head-review".to_string(),
                warning: dux_core::prose::Prose::new()
                    .text("Pushes from this agent would land on ")
                    .name("pr-head-review")
                    .text(", not on the pull request."),
                agreed: true,
            }),
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let PromptState::NameNewAgent {
            request,
            input,
            randomize_name,
            randomized_name,
            copy_changes,
            review_copy,
            ..
        } = &app.prompt
        else {
            panic!("the dialog must stay open, got {:?}", app.prompt);
        };
        assert!(
            matches!(request, CreateAgentRequest::ForkSession { .. }),
            "the fork request must survive the refusal"
        );
        assert_eq!(input.text, "", "the field keeps what was typed");
        assert!(*randomize_name);
        assert_eq!(randomized_name.as_deref(), Some("pet-name"));
        assert!(*copy_changes);
        assert_eq!(
            review_copy.as_ref().map(|question| question.agreed),
            Some(true)
        );
        assert_eq!(app.status.text(), "Agent name cannot be empty.");
    }

    /// Any refusal keeps the dialog open with the name as typed, so it can be
    /// fixed rather than typed again, and the status line says why.
    #[test]
    fn a_refused_name_keeps_the_dialog_open_with_what_was_typed() {
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].title = Some("shiny".to_string());
        app.prompt = PromptState::RenameSession {
            session_id: "session-1".to_string(),
            input: TextInput::with_text("-bad".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let PromptState::RenameSession { input, .. } = &app.prompt else {
            panic!("the dialog stays open")
        };
        assert_eq!(input.text, "-bad");
        assert_eq!(
            app.status.text(),
            dux_core::engine::branch_rename_refusal(
                &dux_core::engine::BranchRenameRejection::MalformedName
            )
        );
        assert_eq!(app.engine.sessions[0].title.as_deref(), Some("shiny"));
    }

    /// The dialog knows the open pull request on the agent's branch from the
    /// sync dux already runs, and folds in the background answer about a
    /// pushed copy only for the agent it asked about.
    #[test]
    fn the_rename_dialog_learns_the_open_pull_request_and_the_pushed_answer() {
        let mut app = test_app(default_bindings());
        let branch = app.engine.sessions[0].branch_name().map(str::to_string);
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![crate::model::AgentPr::found(
                &dux_core::model::PrInfo {
                    number: 42,
                    state: dux_core::model::PrState::Open,
                    title: "Login".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                    url: "https://github.com/o/r/pull/42".to_string(),
                    head_branch: branch,
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );
        app.engine.pr_own_repos.insert(
            "session-1".to_string(),
            dux_core::git::GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
            },
        );
        app.open_rename_session();
        assert!(matches!(
            app.prompt,
            PromptState::RenameSession {
                open_pr: Some(42),
                ..
            }
        ));

        let (tx, rx) = std::sync::mpsc::channel();
        app.rename_pushed_rx = Some(rx);
        tx.send(("someone-else".to_string(), true)).unwrap();
        app.drain_rename_pushed_probe();
        assert!(matches!(
            app.prompt,
            PromptState::RenameSession { pushed: false, .. }
        ));

        let (tx, rx) = std::sync::mpsc::channel();
        app.rename_pushed_rx = Some(rx);
        tx.send(("session-1".to_string(), true)).unwrap();
        app.drain_rename_pushed_probe();
        assert!(matches!(
            app.prompt,
            PromptState::RenameSession { pushed: true, .. }
        ));
        assert!(app.rename_pushed_rx.is_none(), "one answer, then done");
    }

    #[test]
    fn open_rename_session_refuses_when_rename_in_flight() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::BranchRename(sid));

        app.open_rename_session();

        assert!(
            matches!(app.prompt, PromptState::None),
            "no rename prompt should open while one is in flight"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("already in progress"));
    }

    #[test]
    fn apply_rename_session_refuses_when_rename_in_flight() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        let original_title = app.engine.sessions[0].title.clone();
        app.engine
            .mark_in_flight(dux_core::engine::InFlightKey::BranchRename(sid.clone()));

        app.apply_rename_session(
            &sid,
            "brand-new-name",
            dux_core::engine::BranchRename::AlsoTheBranch,
        );

        assert_eq!(
            app.engine.sessions[0].title, original_title,
            "title must not change while a rename is in flight"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("already in progress"));
        assert!(
            !app.engine.rename_expected.contains_key(&sid),
            "no second worker's expected-branch stash should be recorded"
        );
    }

    #[test]
    fn apply_rename_session_says_so_when_the_name_cannot_be_saved() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        let original_title = app.engine.sessions[0].title.clone();
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0])
            .unwrap();
        rusqlite::Connection::open(&app.engine.paths.sessions_db_path)
            .unwrap()
            .execute_batch(
                "create trigger refuse_session_update before update on agent_sessions \
                 begin select raise(abort, 'disk is full'); end",
            )
            .unwrap();

        app.apply_rename_session(
            &sid,
            "brand-new-name",
            dux_core::engine::BranchRename::NameOnly,
        );

        assert_eq!(app.engine.sessions[0].title, original_title);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("disk is full"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn confirm_kill_cancel_restores_selection_modal_state() {
        let mut app = test_app(default_bindings());
        let selected_id = RuntimeTargetId::Agent("session-1".to_string());
        let previous = KillRunningPrompt {
            runtimes: vec![sample_runtime(
                selected_id.clone(),
                KillableRuntimeKind::Agent,
                "agent-branch",
                "demo / codex / agent-branch",
            )],
            list: SearchableList {
                filter: TextInput::with_text("agent".to_string()),
                searching: false,
                selected: 0,
            },
            selected_ids: std::iter::once(selected_id).collect(),
            focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
        };
        app.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: previous.clone(),
            action: KillRunningAction::Selected,
            target_ids: vec![RuntimeTargetId::Agent("session-1".to_string())],
            focus: ConfirmFocus::Cancel,
        });

        app.resolve_confirm_kill_running(ConfirmAnswer::Cancel);

        match &app.prompt {
            PromptState::KillRunning(prompt) => {
                assert_eq!(prompt.list.filter.text, previous.list.filter.text);
                assert_eq!(prompt.selected_ids, previous.selected_ids);
                assert_eq!(prompt.focus, previous.focus);
            }
            other => panic!("expected restored kill-running prompt, got {other:?}"),
        }
    }

    #[test]
    fn kill_selected_removes_running_targets_and_resets_terminal_surface() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn agent"),
        );
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(app.engine.sessions[0].id.clone()),
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
                    .expect("spawn terminal"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        app.active_terminal_id = Some("term-1".to_string());
        app.session_surface = SessionSurface::Terminal;
        app.input_target = InputTarget::None;
        app.fullscreen_overlay = FullscreenOverlay::Terminal;

        let open = |app: &mut App| {
            app.prompt = PromptState::KillRunning(KillRunningPrompt {
                runtimes: app.running_runtime_snapshot(),
                list: SearchableList::new(),
                selected_ids: [
                    RuntimeTargetId::Agent("session-1".to_string()),
                    RuntimeTargetId::Terminal("term-1".to_string()),
                ]
                .into_iter()
                .collect(),
                focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
            });
            app.open_confirm_kill_running_action(KillRunningAction::Selected);
        };

        // Refused while a browser that was looking at one of the targets has
        // just lost its connection: the
        // confirmation stays open naming who, with focus back on Cancel, and
        // nothing is stopped.
        let session_id = app.engine.sessions[0].id.clone();
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "term-1", &session_id);
        open(&mut app);
        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);
        match &app.prompt {
            PromptState::ConfirmKillRunning(confirm) => {
                assert_eq!(confirm.attached.len(), 1);
                assert_eq!(confirm.attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(confirm.focus, ConfirmFocus::Cancel);
            }
            other => panic!("the kill confirmation stays open, got {other:?}"),
        }
        assert!(!app.engine.providers.is_empty());
        assert!(!app.engine.companion_terminals.is_empty());

        // Confirming again kills them over the browser.
        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert!(app.engine.providers.is_empty());
        assert!(app.engine.companion_terminals.is_empty());
        assert_eq!(app.session_surface, SessionSurface::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn kill_selected_warns_when_targets_are_already_gone() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: KillRunningPrompt {
                runtimes: vec![sample_runtime(
                    RuntimeTargetId::Agent("session-1".to_string()),
                    KillableRuntimeKind::Agent,
                    "agent-branch",
                    "demo / codex / agent-branch",
                )],
                list: SearchableList::new(),
                selected_ids: std::iter::once(RuntimeTargetId::Agent("session-1".to_string()))
                    .collect(),
                focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
            },
            action: KillRunningAction::Selected,
            target_ids: vec![RuntimeTargetId::Agent("session-1".to_string())],
            focus: ConfirmFocus::Confirm,
        });

        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(app.status.text().contains("already gone"));
    }

    /// Two tabs of one agent are one agent to kill: the result sentence counts
    /// the agent once, as the confirmation before it did.
    #[test]
    fn killing_two_tabs_of_one_agent_counts_the_agent_once() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        app.engine
            .providers
            .insert(TabId::new(slot_tab), spawn_test_provider(&worktree));
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));

        let targets = vec![
            RuntimeTargetId::Agent(session_id.clone()),
            RuntimeTargetId::Tab("tab-1".to_string()),
        ];
        app.prompt = PromptState::ConfirmKillRunning(ConfirmKillRunningPrompt {
            attached: Vec::new(),
            previous: KillRunningPrompt {
                runtimes: Vec::new(),
                list: SearchableList::new(),
                selected_ids: targets.iter().cloned().collect(),
                focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
            },
            action: KillRunningAction::Selected,
            target_ids: targets,
            focus: ConfirmFocus::Confirm,
        });

        app.resolve_confirm_kill_running(ConfirmAnswer::Confirm);

        assert_eq!(
            app.status.text(),
            "Killed 1 agent. In-progress CLI work was stopped, but the worktree files are \
             still available for review or relaunch."
        );
    }

    #[test]
    fn fork_selected_session_sets_busy_state_and_keeps_fresh_create_flow() {
        let mut app = test_app(default_bindings());

        app.fork_selected_session();

        match &app.prompt {
            PromptState::NameNewAgent {
                request,
                input,
                randomize_name,
                focus,
                ..
            } => {
                assert!(matches!(request, CreateAgentRequest::ForkSession { .. }));
                assert_eq!(input.text, "");
                assert!(!*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::Input);
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
        assert!(!app.engine.is_in_flight(&InFlightKey::CreateAgent));
    }

    /// The save writes the detected base and nothing else: a change made to
    /// the project's row meanwhile stays.
    #[test]
    fn saving_the_inspected_branch_leaves_the_rest_of_the_project_alone() {
        let mut app = test_app(default_bindings());
        let project = inspect_and_hold_the_save(&mut app);
        app.engine
            .session_store
            .update_project_default_provider(&project.id, Some("codex"))
            .unwrap();

        crate::app::test_support::finish_ui_jobs(&mut app);

        let stored = app.engine.session_store.load_projects().unwrap();
        let row = stored.iter().find(|p| p.id == project.id).expect("row");
        assert_eq!(row.default_provider.as_deref(), Some("codex"));
        assert_eq!(row.leading_branch.as_deref(), Some("main"));
    }

    /// A project removed while its base was being saved is not written back,
    /// and no create goes on for it.
    #[test]
    fn saving_the_inspected_branch_skips_a_project_removed_meanwhile() {
        let mut app = test_app(default_bindings());
        let project = inspect_and_hold_the_save(&mut app);
        app.engine.projects.retain(|p| p.id != project.id);
        rusqlite::Connection::open(&app.engine.paths.sessions_db_path)
            .unwrap()
            .execute("delete from projects where id = ?1", [&project.id])
            .unwrap();

        crate::app::test_support::finish_ui_jobs(&mut app);

        let stored = app.engine.session_store.load_projects().unwrap();
        assert!(stored.iter().all(|p| p.id != project.id), "written back");
        assert!(matches!(app.prompt, PromptState::None));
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
    fn the_inspected_branch_is_saved_before_the_create_goes_on() {
        let mut app = test_app(default_bindings());
        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project.clone());
        app.engine
            .worker_tx
            .send(WorkerEvent::CreateAgentBranchInspected {
                project,
                result: Ok(CreateAgentBranchInspection {
                    current_branch: "main".to_string(),
                    leading_branch: "main".to_string(),
                }),
                status_op_id: None,
            })
            .unwrap();
        app.drain_events();
        assert!(matches!(app.prompt, PromptState::None), "{:?}", app.prompt);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);

        crate::app::test_support::finish_ui_jobs(&mut app);
        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
    }

    #[test]
    fn create_agent_always_opens_name_prompt_empty_by_default() {
        let mut app = test_app(default_bindings());

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        match &app.prompt {
            PromptState::NameNewAgent {
                request,
                input,
                randomize_name,
                focus,
                ..
            } => {
                assert!(matches!(request, CreateAgentRequest::NewProject { .. }));
                assert_eq!(input.text, "");
                assert!(!*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::Input);
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
        // Read the outcome from the status set, not the line: on a slow
        // machine the deferred "still reading changed files" spinner can take
        // the line first, which the queue allows, and the outcome waits behind it.
        let outcome =
            "Branch check complete for \"demo\". Confirm or edit the agent name to continue.";
        assert!(
            app.status
                .snapshot()
                .iter()
                .any(|s| s.tone == "info" && s.message == outcome),
            "the branch-check outcome must be recorded; got {:?}",
            app.status.snapshot()
        );
    }

    #[test]
    fn create_agent_known_non_default_branch_opens_name_prompt_with_leading_branch() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        set_remote_default(&repo_path, "main");
        run_git(&repo_path, &["switch", "-c", "feature"]);

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "feature", "main");

        match &app.prompt {
            PromptState::NameNewAgent { request, .. } => match request {
                CreateAgentRequest::NewProject { project, .. } => {
                    assert_eq!(project.current_branch, "feature");
                    assert_eq!(project.leading_branch.as_deref(), Some("main"));
                }
                other => panic!("expected new project request, got {other:?}"),
            },
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn create_agent_heuristic_feature_opens_name_prompt_with_stored_branch() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["switch", "-c", "feature"]);

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "feature", "main");

        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
    }

    #[test]
    fn create_agent_unknown_default_on_main_opens_name_prompt() {
        let mut app = test_app(default_bindings());

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        assert!(matches!(app.prompt, PromptState::NameNewAgent { .. }));
    }

    #[test]
    fn new_project_agent_existing_branch_opens_use_existing_prompt() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);

        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("reuse-me".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        // Git is asked on a worker: the key returns with the dialog closed and
        // a busy, and the question follows the answer.
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        drain_until(&mut app, "confirm-use-existing-branch prompt", |app| {
            matches!(app.prompt, PromptState::ConfirmUseExistingBranch { .. })
        });

        match &app.prompt {
            PromptState::ConfirmUseExistingBranch {
                request,
                branch_name,
                location,
                focus,
            } => {
                assert!(matches!(request, CreateAgentRequest::NewProject { .. }));
                assert_eq!(branch_name, "reuse-me");
                assert_eq!(*location, crate::git::BranchLocation::Local);
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("expected use-existing-branch prompt, got {other:?}"),
        }
    }

    #[test]
    fn name_new_agent_arrows_move_the_caret_and_leave_focus_alone() {
        // Left/Right belong to the shared ToggleSelection key set, which this
        // modal reads as "cycle focus". The field is a single-line text input,
        // so the arrows must reach it instead.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("agent".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, focus, .. } => {
                assert_eq!(input.cursor, 4, "Left should move the caret one char back");
                assert_eq!(
                    *focus,
                    NameNewAgentFocus::Input,
                    "Left must not move focus off the field"
                );
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, focus, .. } => {
                assert_eq!(input.cursor, 5, "Right should move the caret forward");
                assert_eq!(
                    *focus,
                    NameNewAgentFocus::Input,
                    "Right must not move focus off the field"
                );
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn name_new_agent_tab_cycles_forward_and_shift_tab_cycles_backward() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("agent".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        let focus_now = |app: &App| match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => *focus,
            other => panic!("expected NameNewAgent, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::RandomizedNameCheckbox);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::CopyChangesCheckbox);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::Input);

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(
            focus_now(&app),
            NameNewAgentFocus::CopyChangesCheckbox,
            "Shift-Tab should cycle backward"
        );
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        assert_eq!(focus_now(&app), NameNewAgentFocus::RandomizedNameCheckbox);
    }

    #[test]
    fn name_new_agent_h_and_l_still_type_into_the_field() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text(String::new()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        for c in ['h', 'l'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .unwrap();
        }

        match &app.prompt {
            PromptState::NameNewAgent { input, focus, .. } => {
                assert_eq!(input.text, "hl");
                assert_eq!(*focus, NameNewAgentFocus::Input);
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn pull_request_agent_existing_branch_skips_use_existing_prompt() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "feature/pr-42"]);
        app.engine.mark_in_flight(InFlightKey::CreateAgent);

        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::PullRequest {
                project: app.engine.projects[0].clone(),
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 42,
                title: "Fix issue".to_string(),
                state: "OPEN".to_string(),
                head_branch: "feature/pr-42".to_string(),
                custom_name: Some("feature/pr-42".to_string()),
                use_existing_branch: false,
                agents: Vec::new(),
                review_copy: ReviewCopyConsent::default(),
                ask_id: None,
                cloned: None,
            },
            input: TextInput::with_text("feature/pr-42".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("An agent is already being created or forked.")
        );
    }

    #[test]
    fn create_agent_missing_leading_branch_sets_error_without_name_prompt() {
        let mut app = test_app(default_bindings());
        app.engine.projects[0].leading_branch = Some("missing-main".to_string());

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        drain_until(&mut app, "missing leading branch error status", |app| {
            app.status
                .text()
                .contains("leading branch \"missing-main\"")
        });

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("Restore that branch or re-add the project")
        );
    }

    #[test]
    fn project_branch_status_ready_marks_project_not_leading() {
        let mut app = test_app(default_bindings());

        app.engine
            .worker_tx
            .send(WorkerEvent::ProjectBranchStatusReady {
                project_id: app.engine.projects[0].id.clone(),
                result: Ok(("feature".to_string(), ProjectBranchStatus::NotLeading)),
            })
            .unwrap();

        app.drain_events();

        assert_eq!(app.engine.projects[0].current_branch, "feature");
        assert_eq!(
            app.engine.projects[0].branch_status,
            ProjectBranchStatus::NotLeading
        );
    }

    #[test]
    fn checkout_project_default_success_marks_project_leading() {
        let mut app = test_app(default_bindings());
        let mut project = app.engine.projects[0].clone();
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        app.engine.projects[0] = project.clone();

        app.engine
            .worker_tx
            .send(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".to_string(),
                result: Ok(()),
                status_op_id: None,
            })
            .unwrap();

        app.drain_events();

        assert_eq!(app.engine.projects[0].current_branch, "main");
        assert_eq!(
            app.engine.projects[0].branch_status,
            ProjectBranchStatus::Leading
        );
        assert!(app.status.text().contains("Checked out \"main\""));
    }

    #[test]
    fn create_agent_prefills_name_when_randomized_default_enabled() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert!(*randomize_name);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn fork_agent_prefills_name_when_randomized_default_enabled() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = true;

        app.fork_selected_session();

        match &app.prompt {
            PromptState::NameNewAgent {
                request,
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert!(matches!(request, CreateAgentRequest::ForkSession { .. }));
                assert!(*randomize_name);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
        assert!(!app.engine.is_in_flight(&InFlightKey::CreateAgent));
    }

    #[test]
    fn new_agent_from_chooser_opens_naming_modal_honoring_randomize_config() {
        // Creating a new agent from the project chooser must always open the
        // naming modal, and that modal must follow the user's
        // `enable_randomized_pet_name_by_default` config (never force a pet name).
        for randomize in [true, false] {
            let mut app = test_app(default_bindings());
            app.engine
                .config
                .defaults
                .enable_randomized_pet_name_by_default = randomize;
            let project = app.engine.projects[0].clone();
            let inspection = dux_core::worker::CreateAgentBranchInspection {
                current_branch: "main".to_string(),
                leading_branch: "main".to_string(),
            };
            // This is the branch-inspection completion the chooser's new-agent
            // path dispatches into; it is what opens the naming prompt.
            app.continue_create_agent_after_branch_inspection(project, inspection);
            match &app.prompt {
                PromptState::NameNewAgent {
                    request,
                    randomize_name,
                    input,
                    ..
                } => {
                    assert!(matches!(request, CreateAgentRequest::NewProject { .. }));
                    assert_eq!(
                        *randomize_name, randomize,
                        "the naming modal's randomize toggle must follow config",
                    );
                    if randomize {
                        assert!(!input.text.is_empty(), "a pet name is prefilled when on");
                    } else {
                        assert!(input.text.is_empty(), "no pet name is forced when off");
                    }
                }
                other => panic!("expected name-new-agent prompt, got {other:?}"),
            }
        }
    }

    #[test]
    fn new_agent_opens_chooser_listing_all_projects_with_agent_counts() {
        let mut app = test_app(default_bindings());
        // The fixture seeds one project ("demo") with one session; add a second,
        // agent-less project so the chooser must surface both.
        add_agentless_project(&mut app, "project-2", "empty");

        app.execute_command("new-agent").unwrap();

        match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(*intent, ProjectChooserIntent::NewAgent);
                assert_eq!(entries.len(), 2);
                let demo = entries.iter().find(|e| e.id == "project-1").unwrap();
                assert_eq!(demo.agent_count, 1);
                let empty = entries.iter().find(|e| e.id == "project-2").unwrap();
                assert_eq!(empty.agent_count, 0);
            }
            other => panic!("expected PickProject prompt, got {other:?}"),
        }
    }

    #[test]
    fn new_agent_with_no_projects_sets_error_and_opens_no_modal() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.engine.projects.clear();
        app.rebuild_left_items();

        app.execute_command("new-agent").unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("No projects yet"));
    }

    #[test]
    fn chooser_new_agent_on_agentless_project_proceeds_to_branch_inspection() {
        let mut app = test_app(default_bindings());
        // Point the second project at a real repo so branch inspection can run.
        let scratch = tempfile::tempdir().expect("tempdir");
        let repo = scratch.path().join("second-repo");
        app.test_scratch_dirs.push(scratch);
        std::fs::create_dir_all(&repo).unwrap();
        init_test_repo(&repo);
        app.engine.projects.push(Project {
            id: "project-2".to_string(),
            name: "second".to_string(),
            path: repo.to_string_lossy().to_string(),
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
        });

        app.execute_command("new-agent").unwrap();
        // Move to the agent-less second project and confirm.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        // Simulate the branch-inspection worker returning for the chosen project.
        let project = app.engine.projects[1].clone();
        assert_eq!(project.id, "project-2");
        app.engine
            .worker_tx
            .send(WorkerEvent::CreateAgentBranchInspected {
                project,
                result: Ok(CreateAgentBranchInspection {
                    current_branch: "main".to_string(),
                    leading_branch: "main".to_string(),
                }),
                status_op_id: None,
            })
            .unwrap();
        app.drain_events();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::NameNewAgent { request, .. } => match request {
                CreateAgentRequest::NewProject { project, .. } => {
                    assert_eq!(project.id, "project-2");
                }
                other => panic!("expected NewProject request, got {other:?}"),
            },
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    #[test]
    fn pr_chooser_respects_gh_gate() {
        let mut app = test_app(default_bindings());
        // gh integration is disabled in the fixture, so the command must fail
        // fast without opening the chooser.
        assert!(!app.github_pr_agent_command_available());

        app.execute_command("new-agent-from-pr").unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("GitHub PR agent creation requires")
        );
    }

    /// The `refresh-changes` palette command has to be listed by the palette and
    /// has to leave the status line on a FINAL state. A `Busy` that nothing
    /// replaces would sit there as a spinner forever.
    #[test]
    fn refresh_changes_command_is_listed_and_resolves_its_busy() {
        let mut app = test_app(default_bindings());
        assert!(
            app.filtered_palette_commands("refresh-changes")
                .iter()
                .any(|b| b.action == dux_core::action::Action::RefreshChanges),
            "the palette must offer refresh-changes"
        );

        app.execute_command("refresh-changes")
            .expect("refresh changes");
        // The read runs on a worker, so the final lands on a later drain.
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });

        assert_ne!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "the busy must be replaced by a final, got: {}",
            app.status.message()
        );
        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|s| s.tone != crate::statusline::StatusTone::Busy.as_wire()),
            "no keyed busy may be left open"
        );
        assert!(
            app.status.message().contains("Changed files"),
            "the final must say what happened, got: {}",
            app.status.message()
        );
    }

    /// Escape from a project's action list steps back to the project list,
    /// with the same project under the cursor, and a second Escape closes it.
    #[test]
    fn esc_closes_the_project_chooser() {
        let mut app = test_app(default_bindings());
        let other = add_agentless_project(&mut app, "project-2", "empty");
        app.execute_command("manage-projects").unwrap();
        assert!(matches!(app.prompt, PromptState::PickProject { .. }));
        let row_of_other = match &app.prompt {
            PromptState::PickProject { entries, .. } => entries
                .iter()
                .position(|entry| entry.id == other)
                .expect("the agent-less project is listed"),
            _ => unreachable!(),
        };
        for _ in 0..row_of_other {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert!(
            matches!(app.prompt, PromptState::ProjectActions(_)),
            "Enter opens the project's actions, got {:?}",
            app.prompt
        );

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::PickProject {
                intent,
                entries,
                list,
            } => {
                assert_eq!(*intent, ProjectChooserIntent::Manage);
                let visible = list.visible_indices(entries, pick_project_matches);
                assert_eq!(
                    entries[visible[list.selected]].id, other,
                    "the project list comes back on the project it left from"
                );
            }
            other => panic!("Escape steps back to the project list, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// `manage-projects` remembers nothing: after a project's actions were
    /// open, the next project command still acts on the selected agent's own
    /// project, whatever was picked from the list before.
    #[test]
    fn manage_projects_leaves_no_hidden_target_behind() {
        let mut app = test_app(default_bindings());
        let other = add_agentless_project(&mut app, "project-2", "empty");
        let own = app.engine.sessions[0]
            .project_id()
            .expect("the seeded agent has a project")
            .to_string();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");

        app.execute_command("manage-projects").unwrap();
        let row_of_other = match &app.prompt {
            PromptState::PickProject { entries, .. } => entries
                .iter()
                .position(|entry| entry.id == other)
                .expect("listed"),
            other => panic!("expected the project list, got {other:?}"),
        };
        for _ in 0..row_of_other {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(matches!(app.prompt, PromptState::None));

        assert_eq!(
            app.selected_project().map(|p| p.id.clone()),
            Some(own.clone())
        );
        app.execute_command("configure-project-env").unwrap();
        match &app.prompt {
            PromptState::ConfigureProjectEnv { project_id, .. } => assert_eq!(project_id, &own),
            other => panic!("expected the environment editor, got {other:?}"),
        }
    }

    #[test]
    fn disabled_project_worktree_entries_cannot_be_selected_or_confirmed() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.prompt = PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: vec![ProjectWorktreeEntry {
                path: PathBuf::from("/tmp/has-agent"),
                branch_name: "main".to_string(),
                branch: Some("main".to_string()),
                is_managed_by_dux: true,
                existing_session_id: Some("session-1".to_string()),
                is_project_checkout: false,
            }],
            loading: false,
            selected: None,
            error: None,
        });

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert!(matches!(
            app.prompt,
            PromptState::PickProjectWorktree(PickProjectWorktreePrompt { selected: None, .. })
        ));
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
    fn fresh_agent_request_uses_pull_before_create_config_default() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .pull_before_creating_agent_by_default = true;

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        match &app.prompt {
            PromptState::NameNewAgent { request, .. } => match request {
                CreateAgentRequest::NewProject {
                    pull_before_create, ..
                } => assert!(*pull_before_create),
                other => panic!("expected NewProject request, got {other:?}"),
            },
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    /// The fresh-agent prompt has exactly three focus stops (input, pet-name
    /// checkbox, copy checkbox) and no pull-before-create checkbox.
    #[test]
    fn fresh_agent_prompt_does_not_expose_pull_before_create_checkbox() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .pull_before_creating_agent_by_default = true;

        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        let expect_focus = |app: &App, expected: NameNewAgentFocus| match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => assert_eq!(*focus, expected),
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        expect_focus(&app, NameNewAgentFocus::RandomizedNameCheckbox);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        expect_focus(&app, NameNewAgentFocus::CopyChangesCheckbox);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        expect_focus(&app, NameNewAgentFocus::Input);
    }

    /// Fork prompts never show the copy checkbox: forks always copy, so the
    /// focus cycle stays two stops.
    #[test]
    fn fork_prompt_has_no_copy_checkbox_focus_stop() {
        let mut app = test_app(default_bindings());
        app.fork_selected_session();
        assert!(matches!(
            &app.prompt,
            PromptState::NameNewAgent {
                request: CreateAgentRequest::ForkSession { .. },
                ..
            }
        ));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => {
                assert_eq!(*focus, NameNewAgentFocus::RandomizedNameCheckbox);
            }
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::NameNewAgent { focus, .. } => assert_eq!(*focus, NameNewAgentFocus::Input),
            other => panic!("expected NameNewAgent prompt, got {other:?}"),
        }
    }

    /// Confirming the prompt writes the checkbox value into the `NewProject`
    /// request (verified via the use-existing-branch detour, which carries the
    /// finished request without dispatching a worker).
    #[test]
    fn name_prompt_confirm_writes_copy_checkbox_into_request() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);

        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                // Deliberately stale: the checkbox value must overwrite it.
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("reuse-me".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: true,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::ConfirmUseExistingBranch { request, .. } => match request {
                CreateAgentRequest::NewProject {
                    copy_uncommitted_changes,
                    ..
                } => assert!(
                    *copy_uncommitted_changes,
                    "the checkbox value must be written into the request"
                ),
                other => panic!("expected NewProject request, got {other:?}"),
            },
            other => panic!("expected use-existing-branch prompt, got {other:?}"),
        }
    }

    #[test]
    fn name_prompt_toggle_randomized_name_fills_and_clears_input() {
        let mut app = test_app(default_bindings());
        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        let generated = match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                focus,
                ..
            } => {
                assert!(*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::RandomizedNameCheckbox);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
                input.text.clone()
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                ..
            } => {
                assert!(!*randomize_name);
                assert!(input.text.is_empty(), "generated name was {generated}");
                assert!(randomized_name.is_none());
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn fork_action_requires_selected_session() {
        let mut app = test_app(default_bindings());
        app.selected_left = 0;

        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("Select an agent session first to fork.")
        );
    }

    #[test]
    fn fork_uses_source_session_project_not_manage_context() {
        let mut app = test_app(default_bindings());
        // A second project the fork could wrongly pick up.
        let mut other = app.engine.projects[0].clone();
        other.id = "project-2".to_string();
        other.name = "other".to_string();
        app.engine.projects.push(other);
        // Select the seeded session, which belongs to project-1.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(_)))
            .expect("session row");

        app.fork_selected_session();

        match &app.prompt {
            PromptState::NameNewAgent {
                request: CreateAgentRequest::ForkSession { project, .. },
                ..
            } => {
                assert_eq!(
                    project.id, "project-1",
                    "fork must use the source agent's project"
                );
            }
            other => panic!("expected a fork naming prompt, got {other:?}"),
        }
    }

    #[test]
    fn copy_path_copies_selected_session_worktree() {
        let mut app = test_app(default_bindings());
        let _worktree_path = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        app.clipboard = Clipboard::from_fn(|_| Ok(()));

        app.copy_selected_path().unwrap();
        // Result arrives via WorkerEvent; wait for it.
        drain_until(&mut app, "agent path clipboard copy status", |app| {
            app.status.text() == "Agent's path copied to clipboard."
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_eq!(app.status.text(), "Agent's path copied to clipboard.");
    }

    #[test]
    fn copy_path_copies_selected_agent_path() {
        let mut app = test_app(default_bindings());
        // Flat model: copy-path acts on the selected agent's worktree path.
        app.clipboard = Clipboard::from_fn(|_| Ok(()));

        app.copy_selected_path().unwrap();
        drain_until(&mut app, "agent path clipboard copy status", |app| {
            app.status.text() == "Agent's path copied to clipboard."
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_eq!(app.status.text(), "Agent's path copied to clipboard.");
    }

    #[test]
    fn copy_path_with_no_agent_selected_copies_the_project_picked_from_the_list() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(|_| Ok(()));

        // An agent-less project has no row of its own to select.
        let mut agentless = app.engine.projects[0].clone();
        agentless.id = "project-empty".to_string();
        agentless.name = "empty".to_string();
        agentless.path = "/tmp/agentless-project".to_string();
        app.engine.projects.push(agentless);

        // Select a NON-agent row (the InactiveToggle) so there is no agent path.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::InactiveToggle))
            .expect("inactive toggle row");
        assert!(app.selected_session().is_none());

        app.execute_command("copy-path").unwrap();
        let row = match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(
                    *intent,
                    ProjectChooserIntent::Action(crate::app::ProjectAction::CopyPath)
                );
                entries
                    .iter()
                    .position(|entry| entry.id == "project-empty")
                    .expect("the agent-less project is listed")
            }
            other => panic!("copy-path with no agent opens the project list, got {other:?}"),
        };
        for _ in 0..row {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        drain_until(&mut app, "project path clipboard copy status", |app| {
            app.status.text() == "Project's path copied to clipboard."
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn copy_path_with_no_agent_and_no_projects_says_there_is_nothing_to_pick() {
        let mut app = test_app(default_bindings());
        app.engine.projects.clear();
        app.left_items_cache.clear();
        app.selected_left = 0;

        app.copy_selected_path().unwrap();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_eq!(app.status.text(), "No projects yet. Add one first.");
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn the_input_debugger_keeps_only_its_newest_lines_and_stays_pinned() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::DebugInput {
            lines: Vec::new(),
            scroll_offset: 0,
        };
        for _ in 0..crate::app::debug_input::DEBUG_INPUT_MAX_LINES + 10 {
            app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
                .unwrap();
        }
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("the debugger stays open");
        };
        assert_eq!(lines.len(), crate::app::debug_input::DEBUG_INPUT_MAX_LINES);
        assert_eq!(
            usize::from(*scroll_offset),
            lines.len(),
            "the newest line stays on screen"
        );
    }

    #[test]
    fn a_copy_the_clipboard_worker_cannot_take_says_so() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::without_worker();
        app.copy_to_clipboard("selected text", "Terminal text copied to clipboard.");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("clipboard worker is not running"),
            "{}",
            app.status.text()
        );
    }

    /// A copy that outlasts the busy timeout keeps saying it is copying: its
    /// operation is still running, so it must not be replaced by the warning
    /// that says it timed out.
    #[test]
    fn a_copy_still_at_work_past_the_busy_timeout_keeps_saying_it_is_copying() {
        let mut app = test_app(default_bindings());
        // The answer is never drained, so the copy stays at work for the test.
        app.clipboard = Clipboard::from_fn(|_| Ok(()));
        app.copy_to_clipboard("selected text", "Terminal text copied to clipboard.");
        let copying = app.status.text();
        assert!(
            copying.contains("Copying to the clipboard"),
            "the copy starts as a busy: {copying}"
        );

        app.status.tick(
            std::time::Instant::now() + dux_core::statusline::BUSY_TIMEOUT * 2,
            dux_core::statusline::BUSY_TIMEOUT,
        );

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "a copy at work must not read as a timeout: {}",
            app.status.text()
        );
        assert_eq!(app.status.text(), copying);
    }

    #[test]
    fn copy_path_failure_sets_error_status() {
        let mut app = test_app(default_bindings());
        app.clipboard = Clipboard::from_fn(clipboard_fail);

        app.copy_selected_path().unwrap();
        drain_until(&mut app, "clipboard copy failure status", |app| {
            app.status.text().contains("Clipboard copy failed")
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("Clipboard copy failed"));
        assert!(app.status.text().contains("linux clipboard unavailable"));
    }

    #[test]
    fn scroll_page_up_resolves_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollPageUp),
        );
    }

    #[test]
    fn scroll_page_down_resolves_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollPageDown),
        );
    }

    #[test]
    fn scroll_to_top_resolves_home_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollToTop),
        );
    }

    #[test]
    fn scroll_to_top_resolves_home_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollToTop),
        );
    }

    #[test]
    fn scroll_to_bottom_resolves_end_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollToBottom),
        );
    }

    #[test]
    fn scroll_to_bottom_resolves_end_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollToBottom),
        );
    }

    #[test]
    fn scroll_line_down_resolves_space_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineDown),
        );
    }

    #[test]
    fn ctrl_b_does_not_resolve_scroll_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert_ne!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollPageUp),
        );
    }

    #[test]
    fn ctrl_f_does_not_resolve_scroll_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert_ne!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollPageDown),
        );
    }

    #[test]
    fn scroll_line_up_resolves_arrow_up_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineUp),
        );
    }

    #[test]
    fn scroll_line_down_resolves_arrow_down_in_interactive_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::ScrollLineDown),
        );
    }

    #[test]
    fn scroll_line_up_resolves_arrow_up_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollLineUp),
        );
    }

    #[test]
    fn scroll_line_down_resolves_arrow_down_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollLineDown),
        );
    }

    #[test]
    fn scroll_line_down_resolves_space_in_center_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::ScrollLineDown),
        );
    }

    #[test]
    fn esc_clears_active_files_search() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 2, 1)];

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in ['m', 'a', 'i', 'n'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }

        assert!(app.files_search_active);
        assert_eq!(app.files_search.text, "main");

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert!(!app.files_search_active);
        assert!(app.files_search.is_empty());
    }

    /// A scrolled changes list draws a window of its rows, so a click selects
    /// the file drawn under it rather than the one at the same offset from the
    /// list's first row.
    #[test]
    fn a_scrolled_changes_list_selects_the_file_drawn_under_the_click() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        let files = || {
            (0..20)
                .map(|index| changed_file(&format!("{index}.txt"), "M", 1, 0))
                .collect::<Vec<_>>()
        };
        app.engine.unstaged_files = files();
        app.engine.staged_files = files();
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 10;
        // Six rows, scrolled so the selected tenth file is the window's bottom row.
        app.mouse_layout.unstaged_list = Some(Rect::new(78, 1, 21, 6));
        app.mouse_layout.staged_list = Some(Rect::new(78, 10, 21, 6));
        app.unstaged_window_start = 5;
        app.staged_window_start = 5;

        assert_eq!(
            app.mouse_target(79, 6),
            Some(MouseTarget::UnstagedFile(Some(10)))
        );
        assert_eq!(
            app.mouse_target(79, 1),
            Some(MouseTarget::UnstagedFile(Some(5)))
        );

        app.right_section = RightSection::Staged;
        assert_eq!(
            app.mouse_target(79, 15),
            Some(MouseTarget::StagedFile(Some(10)))
        );
    }

    /// `section`'s files.
    fn changes_section_files(app: &App, section: RightSection) -> &[crate::model::ChangedFile] {
        match section {
            RightSection::Staged => &app.engine.staged_files,
            _ => &app.engine.unstaged_files,
        }
    }

    /// A click on a row above the selection of a scrolled changes list selects
    /// the file drawn there without scrolling the rows under the pointer, and the
    /// keys still scroll the window far enough to keep the selected row on screen.
    /// Rendered rather than reasoned about: the row under the pointer has to be
    /// the one the frame buffer shows there.
    #[test]
    fn a_click_on_a_scrolled_changes_row_leaves_the_rows_where_they_are() {
        for section in [RightSection::Unstaged, RightSection::Staged] {
            let (mut app, list, y, drawn) = a_scrolled_changes_list(section);

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                list.x + 1,
                y,
            ));
            assert_eq!(app.right_section, section);
            assert_eq!(
                changes_section_files(&app, section)[app.files_index].path,
                format!("f{drawn}.txt"),
                "{section:?}: the click selects the file drawn on that row"
            );
            let after_rows = screen(&render_at(&mut app, 120, 40));
            let row = after_rows.lines().nth(usize::from(y)).unwrap_or_default();
            assert!(
                row.contains(&format!("f{drawn}.txt")),
                "{section:?}: the click leaves the rows where they were; row {y} now draws: {row}"
            );

            for _ in 0..3 {
                app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
                    .unwrap();
            }
            let moved_rows = screen(&render_at(&mut app, 120, 40));
            let list = drawn_changes_list(&app, section);
            let selected = changes_section_files(&app, section)[app.files_index]
                .path
                .clone();
            let visible = moved_rows
                .lines()
                .skip(usize::from(list.y))
                .take(usize::from(list.height));
            assert!(
                visible.clone().any(|row| row.contains(&selected)),
                "{section:?}: the keys keep {selected} on screen, which now draws: {visible:?}"
            );
        }
    }

    /// Double-clicking a row of a scrolled changes list opens the diff of the
    /// file drawn there, even when the row is above the selected one and a
    /// frame is drawn between the two clicks.
    #[test]
    fn mouse_double_click_on_a_scrolled_changes_row_opens_the_drawn_file() {
        for section in [RightSection::Unstaged, RightSection::Staged] {
            let (mut app, list, y, drawn) = a_scrolled_changes_list(section);
            let drawn_path = format!("f{drawn}.txt");
            init_git_repo_with_modified_file(&app, &drawn_path, "one\n", "two\n");

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                list.x + 1,
                y,
            ));
            render_at(&mut app, 120, 40);
            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                list.x + 1,
                y,
            ));

            let CenterMode::Diff { rel_path, .. } = &app.center_mode else {
                panic!(
                    "{section:?}: a double click opens the diff, got {:?}",
                    app.center_mode
                );
            };
            assert_eq!(
                rel_path, &drawn_path,
                "{section:?}: the diff is for the file drawn under the click"
            );
        }
    }

    #[test]
    fn mouse_journey_can_switch_focus_across_all_panes() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 99, 0));
        assert_eq!(app.focus, FocusPane::Files);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert_eq!(app.focus, FocusPane::Center);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));
        assert_eq!(app.focus, FocusPane::Left);
    }

    #[test]
    fn agent_rows_render_two_lines_and_clicks_map_on_both() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        // Two active agents: two 3-line rows (name, metadata, spacer), no Inactive
        // tail, no scroll.
        let mut second = app.engine.sessions[0].clone();
        second.id = "session-2".to_string();
        second
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "second-branch".to_string();
        second.title = None;
        app.engine.sessions.push(second);
        let ids: Vec<String> = app.engine.sessions.iter().map(|s| s.id.clone()).collect();
        for id in &ids {
            app.engine.mark_session_status(id, SessionStatus::Active);
        }
        app.focus = FocusPane::Left;
        app.rebuild_left_items();

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        // Each agent occupies three consecutive rows in the click map.
        let map = &app.mouse_layout.left_row_to_item;
        assert_eq!(map.first().copied(), Some(0), "row 0 -> agent 0");
        assert_eq!(map.get(1).copied(), Some(0), "row 1 -> agent 0");
        assert_eq!(map.get(2).copied(), Some(0), "row 2 (spacer) -> agent 0");
        assert_eq!(map.get(3).copied(), Some(1), "row 3 -> agent 1");
        assert_eq!(map.get(4).copied(), Some(1), "row 4 -> agent 1");
        assert_eq!(map.get(5).copied(), Some(1), "row 5 (spacer) -> agent 1");

        // Line one carries the name; line two carries the state word.
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            rendered.contains("second-branch"),
            "agent name renders on line one: {rendered}"
        );
        assert!(
            rendered.contains("Idle"),
            "state word renders on line two: {rendered}"
        );

        // A click on ANY of the second agent's three rows resolves to that agent.
        let x = app.mouse_layout.left_list.x;
        let y0 = app.mouse_layout.left_list.y;
        assert_eq!(
            app.mouse_target(x, y0 + 3),
            Some(super::MouseTarget::LeftRow(1)),
            "click on agent 1's name line",
        );
        assert_eq!(
            app.mouse_target(x, y0 + 5),
            Some(super::MouseTarget::LeftRow(1)),
            "click on agent 1's spacer line",
        );
    }

    #[test]
    fn selected_agent_gets_tinted_frame() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let mut second = app.engine.sessions[0].clone();
        second.id = "session-2".to_string();
        second
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "second-branch".to_string();
        app.engine.sessions.push(second);
        for id in app
            .engine
            .sessions
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>()
        {
            app.engine.mark_session_status(&id, SessionStatus::Active);
        }
        app.focus = FocusPane::Left;
        app.rebuild_left_items();
        // Select the SECOND agent: its name/meta/spacer land on rows 3/4/5.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(idx) if *idx == 1))
            .expect("second agent row");

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let buf = terminal.backend().buffer();
        let gx = app.mouse_layout.left_list.x; // the left gutter column
        let x1 = gx + app.mouse_layout.left_list.width; // one past the right edge
        let y0 = app.mouse_layout.left_list.y;
        let tint = app.theme.selection_bar_tint();
        // No accent bar: the left gutter is now a plain tinted pad, not a `▌`.
        assert_ne!(buf[(gx, y0 + 3)].symbol(), "▌", "no bar on the name row");
        assert_ne!(
            buf[(gx, y0 + 4)].symbol(),
            "▌",
            "no bar on the metadata row"
        );
        // The tint fills the content rows edge to edge, both gutters included, so
        // the selection is a clean tinted band with equal left and right padding.
        for x in [gx, gx + 1, x1 - 2, x1 - 1] {
            assert_eq!(buf[(x, y0 + 3)].bg, tint, "name row cell {x} is tinted");
            assert_eq!(buf[(x, y0 + 4)].bg, tint, "metadata row cell {x} is tinted");
        }
        // ...framed by half-cell edges: a `▄` top edge on the row above (agent 0's
        // spacer) and a `▀` bottom edge on this agent's trailing spacer, painted in
        // the tint (the selection background extended a half-cell), not the accent.
        assert_eq!(buf[(gx + 1, y0 + 2)].symbol(), "▄", "top frame edge");
        assert_eq!(buf[(gx + 1, y0 + 5)].symbol(), "▀", "bottom frame edge");
        assert_eq!(buf[(gx + 1, y0 + 2)].fg, tint, "top edge is the tint");
        assert_eq!(buf[(gx + 1, y0 + 5)].fg, tint, "bottom edge is the tint");
    }

    #[test]
    fn selection_blends_when_the_body_is_dimmed() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let mut second = app.engine.sessions[0].clone();
        second.id = "session-2".to_string();
        app.engine.sessions.push(second);
        for id in app
            .engine
            .sessions
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>()
        {
            app.engine.mark_session_status(&id, SessionStatus::Active);
        }
        app.focus = FocusPane::Left;
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(idx) if *idx == 1))
            .expect("second agent row");
        // Open the help overlay so the body is grayscaled behind it.
        app.help_scroll = Some(0);

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let buf = terminal.backend().buffer();
        let gx = app.mouse_layout.left_list.x;
        let y0 = app.mouse_layout.left_list.y;
        // With the body dimmed, the selection is not painted, so the content rows
        // are not left standing with the selection tint behind the dim overlay.
        let tint = app.theme.selection_bar_tint();
        for y in [y0 + 3, y0 + 4] {
            assert_ne!(
                buf[(gx, y)].bg,
                tint,
                "no selection tint survives into the dimmed body at row {y}",
            );
        }
    }

    #[test]
    fn first_agent_selection_paints_tinted_frame() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let id = app.engine.sessions[0].id.clone();
        app.engine.mark_session_status(&id, SessionStatus::Active);
        app.focus = FocusPane::Left;
        app.rebuild_left_items();
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(_)))
            .expect("agent row");

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let buf = terminal.backend().buffer();
        let gx = app.mouse_layout.left_list.x;
        let y0 = app.mouse_layout.left_list.y;
        // The first agent's name row lands flush at the top of the click surface
        // (the reserved margin is folded into `left_list.y`). Its selection is the
        // tinted band, no accent bar.
        assert_ne!(
            buf[(gx, y0)].symbol(),
            "▌",
            "no accent bar on the first agent"
        );
        assert_eq!(
            buf[(gx, y0)].bg,
            app.theme.selection_bar_tint(),
            "the first agent's name row is tinted edge to edge",
        );
    }

    #[test]
    fn inactive_rule_shows_only_when_the_toggle_is_unselected() {
        // The rule keeps the right padding: its last column stops a gutter short
        // of the pane edge, so the rightmost cell of the label row stays blank.
        fn toggle_rule_right_pad_is_blank(app: &mut App) -> bool {
            let backend = TestBackend::new(120, 30);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal
                .draw(|frame| app.render(frame))
                .expect("render frame");
            let toggle_idx = app
                .left_items()
                .iter()
                .position(|i| matches!(i, LeftItem::InactiveToggle))
                .expect("toggle");
            let rel = app
                .mouse_layout
                .left_row_to_item
                .iter()
                .rposition(|&i| i == toggle_idx)
                .expect("toggle row");
            let y = app.mouse_layout.left_list.y + usize_to_u16_wrapping(rel.saturating_sub(1));
            let lx = app.mouse_layout.left_list.x;
            let lw = app.mouse_layout.left_list.width;
            let buf = terminal.backend().buffer();
            buf[(lx + lw - 1, y)].symbol() == " "
        }
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        fn toggle_row_has_rule(app: &mut App) -> bool {
            let backend = TestBackend::new(120, 30);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal
                .draw(|frame| app.render(frame))
                .expect("render frame");
            let toggle_idx = app
                .left_items()
                .iter()
                .position(|i| matches!(i, LeftItem::InactiveToggle))
                .expect("toggle");
            let rel = app
                .mouse_layout
                .left_row_to_item
                .iter()
                .rposition(|&i| i == toggle_idx)
                .expect("toggle row");
            // The toggle ends with a trailing spacer; its label is one row up.
            let y = app.mouse_layout.left_list.y + usize_to_u16_wrapping(rel.saturating_sub(1));
            let lx = app.mouse_layout.left_list.x;
            let lw = app.mouse_layout.left_list.width;
            let buf = terminal.backend().buffer();
            (lx..lx + lw).any(|x| buf[(x, y)].symbol() == "─")
        }

        let mut app = test_app(default_bindings());
        // One active agent + one Exited agent, so the list has an Inactive toggle.
        let mut inactive = app.engine.sessions[0].clone();
        inactive.id = "inactive-1".to_string();
        app.engine.sessions.push(inactive);
        let active_id = app.engine.sessions[0].id.clone();
        app.engine
            .mark_session_status(&active_id, SessionStatus::Active);
        app.engine
            .mark_session_status("inactive-1", SessionStatus::Exited);
        app.focus = FocusPane::Left;
        app.rebuild_left_items();
        let toggle_idx = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::InactiveToggle))
            .expect("toggle");

        // Selection on the active agent (not the toggle): the rule shows.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(_)))
            .expect("agent row");
        assert!(
            toggle_row_has_rule(&mut app),
            "the rule shows while the toggle is unselected",
        );
        assert!(
            toggle_rule_right_pad_is_blank(&mut app),
            "the rule stops a gutter short of the right edge",
        );

        // Selecting the toggle hides the rule (it takes the full-width highlight).
        app.selected_left = toggle_idx;
        assert!(
            !toggle_row_has_rule(&mut app),
            "no rule while the toggle is selected",
        );
    }

    #[test]
    fn long_agent_name_is_ellipsized_to_the_pane_width() {
        use crate::model::SessionStatus;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let id = app.engine.sessions[0].id.clone();
        app.engine.mark_session_status(&id, SessionStatus::Active);
        // A title far wider than any reasonable left-pane width.
        app.engine.sessions[0].title =
            Some("this-is-an-extremely-long-agent-name-that-cannot-possibly-fit".to_string());
        app.focus = FocusPane::Left;
        app.rebuild_left_items();

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let buf = terminal.backend().buffer();
        let body = app.mouse_layout.left_list; // click surface (full pane inner)
        // The name row is the first agent's top row. Scan it for an ellipsis and
        // confirm nothing bled past the pane's right edge.
        let name_y = body.y;
        let row: String = (body.x..body.x + body.width)
            .map(|x| buf[(x, name_y)].symbol())
            .collect();
        assert!(
            row.contains('…'),
            "the overflowing name is ellipsized: {row:?}",
        );
    }

    #[test]
    fn pr_badge_is_right_aligned_on_the_agent_row() {
        use crate::model::{PrInfo, PrState, SessionStatus};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let id = app.engine.sessions[0].id.clone();
        app.engine.mark_session_status(&id, SessionStatus::Active);
        app.engine.agent_prs.insert(
            id.clone(),
            vec![crate::model::AgentPr::found(
                &PrInfo {
                    number: 42,
                    state: PrState::Open,
                    title: "Demo".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "owner/repo".to_string(),
                    url: "https://github.com/owner/repo/pull/42".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );
        app.focus = FocusPane::Left;
        app.rebuild_left_items();
        app.selected_left = app.first_selectable_left_item().expect("agent row");

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let buf = terminal.backend().buffer();
        let body = app.mouse_layout.left_list; // click surface (pane inner)
        let name_y = body.y; // the first agent's name row
        // Text renders inset one gutter from the pane edge, so the last text
        // column is width-2. The badge is pinned flush there: the 4 cells ending
        // at that column spell "⎇#42".
        let last = body.x + body.width - 2;
        let tail: String = (last - 3..=last)
            .map(|x| buf[(x, name_y)].symbol())
            .collect();
        assert_eq!(
            tail, "⎇#42",
            "PR badge is flush against the right text edge"
        );
    }

    #[test]
    fn mouse_double_click_center_agent_pane_opens_fullscreen() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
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

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// A double click never steals clicks from a mouse-aware child: with
    /// mouse tracking on, both clicks are forwarded to the child and the
    /// pane stays minimized.
    #[test]
    fn mouse_double_click_does_not_maximize_a_mouse_mode_child() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Center;
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
            PtyClient::spawn(
                "sh",
                &[
                    "-c".to_string(),
                    "printf '\\033[?1000h'; sleep 5".to_string(),
                ],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty"),
        );
        // Wait for the child's mouse-tracking DECSET to be parsed.
        let mut mouse_mode = false;
        for _ in 0..200 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
            {
                mouse_mode = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            mouse_mode,
            "test setup: the child must have mouse tracking on"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "the clicks still focus the pane"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a mouse-aware child owns its clicks, so a double click must not maximize"
        );
        assert_eq!(app.input_target, InputTarget::None);
    }

    // -- Windowed click forwarding to a mouse-aware child --

    /// A plain left click inside the windowed pane of a `?1000h` child is
    /// focused AND forwarded as a translated SGR press, stamped as a pointer
    /// report, and a rapid second click is just a second forwarded click,
    /// never a maximize.
    #[test]
    fn windowed_click_on_a_mouse_mode_child_forwards_the_translated_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.focus = FocusPane::Left;

        // focused_term is (21,1,55,16); a click at screen (30,5) translates to
        // child cell (10,5) in 1-based SGR coordinates.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.focus, FocusPane::Center, "the click still focuses");
        assert_eq!(
            app.center_mouse_forward,
            Some(0),
            "the press must arm the forwarding drag state"
        );
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        assert!(
            app.engine.pty_pointer.contains_key(&slot_tab),
            "a forwarded press must stamp the pointer window, not typing"
        );
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(app.center_mouse_forward, None);
        wait_for_forwarded_echo(&app, "[<0;10;5m");

        // The rapid second click: forwarded again, no maximize.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        let rendered = wait_for_forwarded_echo(&app, "[<0;10;5m^[[<0;10;5M");
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a double click on a mouse-mode child is two forwarded clicks, not a maximize; got {rendered:?}"
        );
        assert_eq!(app.input_target, InputTarget::None);
    }

    /// With button-drag tracking (`?1002h`) on, dragging a held button sends
    /// motion reports (button + 32), clamped to the pane edge mid-drag.
    #[test]
    fn windowed_drag_sends_motion_reports_to_a_drag_tracking_child() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1002h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 35, 6));
        wait_for_forwarded_echo(&app, "[<32;15;6M");

        // A drag that leaves the pane is clamped to the edge, like xterm.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
        wait_for_forwarded_echo(&app, "[<32;1;1M");

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 6));
        wait_for_forwarded_echo(&app, "[<0;15;6m");
    }

    /// A click-only (`?1000h`) child gets presses and releases but NO motion
    /// reports: a real emulator would never send it any.
    #[test]
    fn windowed_drag_sends_no_motion_to_a_click_only_child() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 35, 6));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 6));

        let rendered = wait_for_forwarded_echo(&app, "[<0;15;6m");
        assert!(
            !rendered.contains("[<32;"),
            "a 1000-only child must receive no motion reports; got {rendered:?}"
        );
    }

    /// The RELEASE must always be delivered, even when the pointer left the
    /// pane: its coordinates clamp to the pane edge. (Deleting the clamp
    /// makes the translation reject the out-of-pane coordinates and drop the
    /// release, leaving the child with a stuck button, so this test fails.)
    #[test]
    fn windowed_release_outside_the_pane_is_clamped_and_delivered() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        // (0,0) is far outside focused_term (21,1,55,16): clamped to the pane's
        // top-left content cell, which is (1,1) in child coordinates.
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 0, 0));

        assert_eq!(
            app.center_mouse_forward, None,
            "the release must disarm the forwarding state"
        );
        wait_for_forwarded_echo(&app, "[<0;1;1m");
    }

    /// A modified click (Shift/Alt/Ctrl held) is NOT forwarded: it stays
    /// dux's host-selection story, exactly as in a real emulator.
    #[test]
    fn windowed_modified_click_is_not_forwarded() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.focus = FocusPane::Left;

        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: 5,
            modifiers: KeyModifiers::SHIFT,
        });

        assert_eq!(app.focus, FocusPane::Center, "the click still focuses");
        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a modified click must not reach the child; got {rendered:?}"
        );
    }

    /// A child without mouse tracking keeps today's behavior: the click only
    /// focuses the pane and nothing reaches the PTY.
    #[test]
    fn windowed_click_on_a_child_without_mouse_mode_only_focuses() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "no mouse mode means no forwarded reports; got {rendered:?}"
        );
    }

    /// While scrolled back the scroll vocabulary owns the pane, so a click is
    /// not forwarded (it would land on cells the child is not showing).
    #[test]
    fn windowed_click_is_not_forwarded_while_scrolled_back() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a scrolled-back pane must not forward clicks; got {rendered:?}"
        );
    }

    // -- A click on a linked cell opens the link --

    /// The cell beside the link is an ordinary cell, and an ordinary click on a
    /// mouse-tracking child is still the child's.
    #[test]
    fn windowed_click_on_an_unlinked_cell_is_forwarded_as_before() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        // One column to the right of the linked cell.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 31, 5));

        assert_eq!(app.center_mouse_forward, Some(0));
        wait_for_forwarded_echo(&app, "[<0;11;5M");
        nothing_opened(&rx);
    }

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

    /// Scrolled back, the snapshot IS the scrolled view and its cells are
    /// viewport-relative, so the link the user can see is the link that opens
    /// and no scrollback offset is ever added to the lookup.
    #[test]
    fn a_link_in_scrollback_opens_from_the_row_the_user_can_see() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        app.scroll_mode
            .insert(app.engine.sessions[0].slot_tab_id().to_string());
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/history");
        // A snapshot taken well above the live edge resolves the same point to
        // the same cell: adding the offset anywhere in the lookup moves it.
        app.part_snapshots.main.buf.scrollback_offset = 120;
        app.part_snapshots.main.buf.scrollback_total = 400;

        assert_eq!(
            app.link_at_screen_point(30, 5),
            Some("https://example.com/history"),
            "the row the user is looking at is the row that answers"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(opened_url(&rx), "https://example.com/history");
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

    /// The buffer the hit test reads is a REUSED one: it holds whatever was
    /// last painted into it. A pane with no live child of its own is showing
    /// nothing of its own, so a click on it must find no link rather than the
    /// previous agent's.
    #[test]
    fn a_pane_with_no_live_child_of_its_own_finds_no_link() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
        assert!(
            app.link_at_screen_point(30, 5).is_some(),
            "test setup: the agent on screen does carry the link"
        );

        // A dormant surface: selected, with nothing running behind it, while
        // the buffer still holds the previous agent's cells.
        app.session_surface = SessionSurface::Terminal;
        app.active_terminal_id = Some("terminal-dormant".to_string());

        assert_eq!(
            app.link_at_screen_point(30, 5),
            None,
            "the cells belong to a pane that is not the one being clicked"
        );
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        nothing_opened(&rx);
    }

    // -- The pending-press lifecycle --

    /// The host lost focus between press and release, so the release is
    /// somebody else's window's. Driven through the real crossterm event the
    /// run loop hands over, not through the retirement helper.
    #[test]
    fn a_host_focus_loss_retires_a_pending_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert!(app.pending_link_click.is_some());

        app.handle_terminal_event(ratatui::crossterm::event::Event::FocusLost);

        assert!(app.pending_link_click.is_none());
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        nothing_opened(&rx);
    }

    /// The same through the raw focus-out report, which is the only focus
    /// notice the interactive path ever sees.
    #[test]
    fn a_raw_focus_out_report_retires_a_pending_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        app.process_raw_input_bytes(b"\x1b[<0;31;6M");
        assert!(app.pending_link_click.is_some());

        app.process_raw_input_bytes(b"\x1b[O");

        assert!(app.pending_link_click.is_none());
        app.process_raw_input_bytes(b"\x1b[<0;31;6m");
        nothing_opened(&rx);
    }

    /// The host window resized under the press: the grid reflowed and the cell
    /// the press was aimed at moved with it.
    #[test]
    fn a_host_resize_retires_a_pending_press() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        let rx = recording_opener(&mut app);
        install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");

        // One completed click first, so the repeat-open guard is armed and the
        // resize has both records to clear.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        assert_eq!(opened_url(&rx), "https://example.com/pr/1");
        assert!(
            app.last_link_open.is_some(),
            "test setup: the guard is armed"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert!(app.pending_link_click.is_some());

        app.handle_terminal_event(ratatui::crossterm::event::Event::Resize(120, 40));

        assert!(app.pending_link_click.is_none());
        assert!(
            app.last_link_open.is_none(),
            "the repeat-open guard names a cell, which the reflow moved too"
        );
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));
        nothing_opened(&rx);
    }

    // -- The opener seam --

    /// Opening a pull request in the browser names the address while it opens
    /// and the pull request once it has opened, each as a chip.
    #[test]
    fn a_pull_request_opened_in_the_browser_draws_its_names_as_chips() {
        let mut app = test_app(default_bindings());
        let _opened = recording_opener(&mut app);
        let url = install_pr_banner(&mut app);
        app.open_current_pr_in_browser();
        assert!(
            status_chip_names(&app, "the opening busy").contains(&url),
            "{}",
            app.status.text()
        );
        let _ = wait_for_status(&mut app, "Opened PR");
        assert!(
            status_chip_names(&app, "the opened pull request")
                .contains(&"owner/repo#42".to_string()),
            "{}",
            app.status.text()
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

    // -- The pure decisions --

    /// The lookup reads the snapshot's own interned table, so a cell pointing
    /// past its end (the emulator's 256-URI cap leaves later links unrecorded)
    /// resolves to nothing rather than to somebody else's address, and a
    /// rebuilt table is read fresh.
    #[test]
    fn the_link_lookup_follows_the_snapshots_own_table() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "");
        app.part_snapshots.main.buf.rows = 16;
        app.part_snapshots.main.buf.cols = 55;
        app.part_snapshots.main.buf.links = (0..256)
            .map(|i| format!("https://example.com/{i}"))
            .collect();
        app.part_snapshots.main.last_id = app.selected_terminal_surface_id();
        let cell = |col: u16, link: u16| crate::pty::SnapshotCell {
            row: 0,
            col,
            symbol: "x".into(),
            fg: crate::pty::CellColor::Reset,
            bg: crate::pty::CellColor::Reset,
            modifier: crate::pty::CellModifier::default(),
            link: Some(link),
        };
        // The 256th interned URI is index 255; index 256 is one past the end.
        app.part_snapshots.main.buf.cells = vec![cell(0, 255), cell(1, 256)];

        assert_eq!(
            app.link_at_screen_point(21, 1),
            Some("https://example.com/255")
        );
        assert_eq!(
            app.link_at_screen_point(22, 1),
            None,
            "a cell pointing past the table must resolve to nothing"
        );

        // A rebuild replaces the table; the same cell now names the new address.
        app.part_snapshots.main.buf.links = vec!["https://example.com/rebuilt".to_string()];
        app.part_snapshots.main.buf.cells = vec![cell(0, 0)];
        assert_eq!(
            app.link_at_screen_point(21, 1),
            Some("https://example.com/rebuilt")
        );
    }

    // -- The fullscreen raw-input path --

    /// The hatch works in fullscreen too, and the raw bytes carry the Ctrl bit
    /// on every report of the gesture, so the press, the drag and the release
    /// are all rebuilt rather than passed through.
    #[test]
    fn fullscreen_ctrl_click_forwards_a_plain_press_drag_and_release() {
        let (mut app, rx) = interactive_link_app();

        // cb 16 is a left press with Ctrl held; cb 48 the drag that follows it.
        app.process_raw_input_bytes(&sgr_press(16, 31, 6));
        wait_for_forwarded_echo(&app, "[<0;10;5M");
        app.process_raw_input_bytes(&sgr_press(48, 33, 6));
        app.process_raw_input_bytes(b"\x1b[<16;33;6m");

        let rendered = wait_for_forwarded_echo(&app, "[<0;12;5m");
        assert!(
            !rendered.contains("[<16;") && !rendered.contains("[<48;"),
            "no part of the hatch gesture may carry its modifier bit to the child; got {rendered:?}"
        );
        assert_eq!(
            app.center_mouse_forward, None,
            "the release must disarm the forwarding record"
        );
        nothing_opened(&rx);
    }

    /// The divider grip is dux's (the mouse "dux wins" rule): when a divider
    /// column overlaps the terminal rect, the resize drag wins over click
    /// forwarding.
    #[test]
    fn windowed_divider_drag_wins_over_click_forwarding() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        // Stretch the recorded terminal rect over the left divider column
        // (center.x == 20 in the synthetic layout) so the two claims overlap.
        app.mouse_layout.focused_term = Some(Rect::new(20, 1, 56, 16));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 5));

        assert_eq!(
            app.mouse_drag,
            Some(DraggedDivider::Left),
            "the divider grab must win"
        );
        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a divider grab must not also forward a click; got {rendered:?}"
        );
        // Clean up the drag so the Up arm does not persist pane widths.
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 20, 5));
    }

    /// Middle and right buttons forward with their SGR codes (1 and 2).
    #[test]
    fn windowed_middle_and_right_clicks_forward_their_button_codes() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Right), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Right), 30, 5));
        wait_for_forwarded_echo(&app, "[<2;10;5M");
        wait_for_forwarded_echo(&app, "[<2;10;5m");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Middle), 30, 5));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Middle), 30, 5));
        wait_for_forwarded_echo(&app, "[<1;10;5M");
        wait_for_forwarded_echo(&app, "[<1;10;5m");
    }

    /// The macro bar suspends the pane for the mouse exactly as it does for
    /// keys (`center_typeable()` excludes it): a click inside the agent area
    /// with the bar open is NOT forwarded.
    #[test]
    fn windowed_click_is_not_forwarded_while_the_macro_bar_is_open() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.macro_bar = Some(crate::app::MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::None,
        });

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a click while the macro bar is open must not reach the child; got {rendered:?}"
        );
    }

    /// Resize mode suspends the pane for the mouse exactly as it does for
    /// keys: a click inside the agent area in resize mode is NOT forwarded.
    #[test]
    fn windowed_click_is_not_forwarded_in_resize_mode() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");
        app.resize_mode = true;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));

        assert_eq!(app.center_mouse_forward, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<"),
            "a click in resize mode must not reach the child; got {rendered:?}"
        );
    }

    /// A SECOND button pressed mid-drag releases the in-flight button before
    /// arming the new one: the single-slot forward state can carry one
    /// lifecycle, and silently overwriting it stranded the first button as
    /// held forever on the child.
    #[test]
    fn a_second_button_pressed_mid_drag_releases_the_first() {
        let mut app = test_app(default_bindings());
        install_mouse_forward_child(&mut app, "\\033[?1000h");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        wait_for_forwarded_echo(&app, "[<0;10;5M");

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Right), 31, 5));

        assert_eq!(
            app.center_mouse_forward,
            Some(2),
            "the new press must own the forward slot"
        );
        // The left button's release lands at the new press's position,
        // BEFORE the right button's press.
        wait_for_forwarded_echo(&app, "[<0;11;5m^[[<2;11;5M");
    }

    /// A child that dropped mouse tracking MID-DRAG no longer wants any
    /// report: the release writes nothing and the state just clears
    /// (writing it anyway would type raw SGR bytes at the replacement app).
    #[test]
    fn release_is_not_written_when_the_child_dropped_mouse_mode_mid_drag() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        // Enable tracking, swallow the 10-byte press report, then DISABLE
        // tracking, then echo everything else: the release (if wrongly
        // written) would render as visible `^[[<0;10;5m` text.
        let cmd = "stty raw -echo; printf '\\033[?1000h'; head -c 10 >/dev/null; \
                   printf '\\033[?1000l'; exec cat -v"
            .to_string();
        let client = PtyClient::spawn(
            "/bin/sh",
            &["-c".to_string(), cmd],
            std::path::Path::new("."),
            24,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;
        app.center_mode = CenterMode::Agent;
        install_mouse_layout(&mut app);
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_mouse_mode),
            "the child never enabled mouse tracking"
        );

        // The press ("\\x1b[<0;10;5M", 10 bytes) is swallowed by `head`,
        // after which the child turns tracking off.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(|p| !p.has_mouse_mode())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.selected_terminal_surface_client()
                .is_some_and(|p| !p.has_mouse_mode()),
            "the child never dropped mouse tracking"
        );

        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 30, 5));

        assert_eq!(
            app.center_mouse_forward, None,
            "the release must still disarm the forwarding state"
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        let rendered = forwarded_echo(&app);
        assert!(
            !rendered.contains("[<0;10;5m"),
            "no release report may reach a child that dropped tracking; got {rendered:?}"
        );
    }

    #[test]
    fn mouse_double_click_center_from_left_pane_opens_fullscreen() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.center_mode = CenterMode::Agent;
        app.focus = FocusPane::Left;
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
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

        // First click focuses the center pane (from Left).
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);

        // Second click completes the double-click and activates fullscreen.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 5));
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    /// Spawn a real child that prints enough lines to build alacritty history,
    /// wait until the child has printed EVERYTHING, and only then seed the
    /// scrollback offset to `lines`.
    ///
    /// Waiting is the whole point. `seq` is line buffered on a terminal, so its
    /// 200 lines arrive as many small writes, and both `set_scrollback` and
    /// `scroll` CLAMP to the history that exists at the instant they run: a seed
    /// taken mid-stream and the wheel step the caller makes right after it clamp
    /// against different, still-growing histories and disagree. Seeding after
    /// the stream is over means both calls clamp against the same, final
    /// history.
    ///
    /// The child therefore prints a sentinel with NO trailing newline after the
    /// numbers, so its cursor parks at a position no earlier write can produce
    /// (every `seq` line ends in a newline and leaves the cursor at column 0).
    /// `wait_for_agent_cursor` blocking on that position proves the whole
    /// stream ahead of it was ingested, and `sleep` then keeps the PTY silent,
    /// so 200 lines of history are all present before anything is seeded.
    /// That guarantee rests on the tail of the command staying SILENT: anything
    /// printed after the sentinel would move the cursor off the awaited
    /// position, and the failure would surface as a confusing
    /// `wait_for_agent_cursor` timeout rather than as "the sentinel is no longer
    /// the last thing written".
    fn install_scrolled_pty(app: &mut App, lines: usize) {
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let args = vec![
            "-c".to_string(),
            "seq 1 200; printf READY; sleep 30".to_string(),
        ];
        let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 24, 80, 1000)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.session_surface = SessionSurface::Agent;

        // Last row of the 24-row grid, just past the 5-character sentinel.
        crate::app::test_support::wait_for_agent_cursor(app, 23, 5);

        let provider = app
            .selected_terminal_surface_client()
            .expect("provider for selected session");
        provider.set_scrollback(lines);
        assert_eq!(
            provider.scrollback_offset(),
            lines,
            "the seed itself failed: the PTY did not have {lines} rows of \
             history to scroll back into, so any assertion about the wheel \
             step past this point would be measuring the clamp instead"
        );
    }

    // -- A selection must follow its TEXT, not its screen row --

    /// One wheel tick over the inline PTY pane scrolls the LOCAL scrollback by
    /// exactly `MOUSE_WHEEL_LINES` (3), not 1. The child (`sh`) has no mouse
    /// tracking and no alt screen, so the wheel takes the local-scroll branch.
    #[test]
    fn mouse_wheel_over_pty_pane_scrolls_three_lines_per_tick() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        install_scrolled_pty(&mut app, 10);

        // (30, 5) is inside the center pane / agent terminal area.
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 30, 5));

        let offset = app
            .selected_terminal_surface_client()
            .expect("provider")
            .scrollback_offset();
        // LITERAL 13, not `10 + MOUSE_WHEEL_LINES`: asserting against the
        // constant would track any change to it and never fail, pinning
        // nothing. Three lines per tick is the contract.
        assert_eq!(
            offset, 13,
            "a wheel tick must scroll exactly 3 lines further back"
        );
    }

    /// The same 3-line wheel step must hold on the (non-interactive) fullscreen
    /// PTY surface, which routes through the same `handle_center_mouse_wheel`
    /// via `mouse_target`'s fullscreen branch.
    #[test]
    fn mouse_wheel_in_fullscreen_pty_scrolls_three_lines_per_tick() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        install_scrolled_pty(&mut app, 10);
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 30, 5));

        let offset = app
            .selected_terminal_surface_client()
            .expect("provider")
            .scrollback_offset();
        // Literal 13 for the same reason as the inline-pane test above.
        assert_eq!(
            offset, 13,
            "the fullscreen surface shares the 3-line wheel step"
        );
    }

    // -- Maximized (fullscreen) surfaces must not answer windowed geometry --
    //
    // These tests deliberately RENDER into a `TestBackend` instead of using
    // `install_mouse_layout`. The synthetic fixture records no tab regions at
    // all and hand-picks divider columns, so it cannot reproduce the bug:
    // the stale rects only exist because a real frame recorded them.

    /// A tab strip an agent row drew leaves no clickable rects once a project
    /// terminal row is selected: a click where the pills used to be reaches the
    /// terminal's pane instead of being swallowed.
    #[test]
    fn a_terminal_row_takes_the_clicks_an_agent_s_tab_strip_left_behind() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let (_, pills) = app
            .agent_tab_regions
            .first()
            .cloned()
            .expect("the agent's strip is drawn");
        assert!(
            !pills.is_empty() && pills.width > 0,
            "test premise: the agent's strip published a pill"
        );

        app.engine
            .create_standalone_terminal(24, 80)
            .expect("a standalone terminal");
        app.rebuild_left_items();
        let row = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Terminal(_)))
            .expect("the terminal's row");
        app.select_left_agent_item(row);
        draw_frame(&mut app, &mut terminal);
        assert!(
            app.agent_tab_regions.is_empty(),
            "a terminal row draws no agent tabs, so no pill stays clickable"
        );

        let term = app
            .mouse_layout
            .focused_term
            .expect("the terminal row draws its grid");
        assert_eq!(
            pills.y + 1,
            term.y,
            "test premise: the stale pill row is the terminal's top border, \
             {pills:?} {term:?}"
        );
        let column = pills.x + pills.width / 2;
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            column,
            pills.y,
        ));

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "the click reaches the terminal's pane rather than a pill that is no longer drawn"
        );
        assert!(app.tab_drag.is_none(), "no pill drag starts under it");
    }

    /// A tab strip an agent row drew leaves no clickable rects once the centre
    /// pane shows a diff: a click where the pills used to be neither switches
    /// the hidden agent's tab nor starts a tab drag.
    #[test]
    fn a_diff_in_the_centre_pane_takes_the_clicks_an_agent_s_tab_strip_left_behind() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let focused = app.focused_tab_id(&session_id);
        let (other_tab, pills) = app
            .agent_tab_regions
            .iter()
            .find(|(tab_id, _)| *tab_id != focused)
            .cloned()
            .expect("the agent's strip draws the other tab's pill");
        assert!(pills.width > 0, "test premise: the pill has cells");

        app.center_mode = CenterMode::Diff {
            lines: std::sync::Arc::new(Vec::new()),
            scroll: 0,
            gutter_width: 0,
            worktree_path: "/tmp/worktree".to_string(),
            rel_path: "notes.md".to_string(),
        };
        draw_frame(&mut app, &mut terminal);

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            pills.x + 1,
            pills.y,
        ));

        assert_eq!(
            app.focused_tab_id(&session_id),
            focused,
            "a click where {other_tab}'s pill was must not switch the hidden agent's tab"
        );
        assert!(app.tab_drag.is_none(), "no pill drag starts under it");
        assert!(
            app.agent_tab_regions.is_empty(),
            "a diff draws no tab strip, so no pill stays clickable"
        );
    }

    /// A maximized agent draws no pane dividers, but the windowed layout's
    /// divider columns are still recorded. A click inside the maximized
    /// surface that happens to land on one of those columns must not start a
    /// resize drag on an invisible divider.
    #[test]
    fn click_inside_maximized_agent_starts_no_resize_drag() {
        let mut app = test_app(default_bindings());
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);

        // The windowed left divider column, as the real layout recorded it.
        let divider = app.mouse_layout.left.x + app.mouse_layout.left.width.saturating_sub(1);

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");
        assert!(
            divider >= term.x && divider < term.x + term.width,
            "the divider column must fall INSIDE the maximized surface or this test proves nothing"
        );
        let row = term.y + term.height / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider, row));

        assert!(
            app.mouse_drag.is_none(),
            "a click inside the maximized agent must not grab an invisible pane divider"
        );
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::Agent,
            "the click was inside, so the surface stays maximized"
        );
    }

    /// The maximized agent renders no tab strip, so a frame drawn while it is
    /// up must leave no clickable tab rects behind. This is the RENDERER half
    /// of the defence (`render_overlay` clears the registry).
    #[test]
    fn maximized_agent_frame_leaves_no_clickable_tab_rects() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;

        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        assert!(
            !app.agent_tab_regions.is_empty(),
            "the windowed frame must record tab rects or this test proves nothing"
        );

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        draw_frame(&mut app, &mut terminal);

        assert!(
            app.agent_tab_regions.is_empty(),
            "a maximized frame draws no tabs, so it must leave no clickable tab rects behind"
        );
    }

    /// The INPUT half of the same defence: the `windowed` gate on the tab
    /// hit-test.
    ///
    /// The renderer clearing the registry is what makes this unreachable
    /// today, so a test that lets the clear happen proves nothing about the
    /// gate: with the registry empty the hit-test returns `false` whatever the
    /// gate says. So the rects are deliberately put BACK after the maximized
    /// frame, standing in for "some future path reaches the tab hit-test" that
    /// the guard's own comment names.
    #[test]
    fn click_inside_maximized_agent_switches_no_tab() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        seed_input_tab(&mut app, &session_id, "tab-2", "claude", 1);
        app.center_mode = CenterMode::Agent;

        let mut terminal = test_terminal();
        // The WINDOWED frame is what records the clickable tab rects.
        draw_frame(&mut app, &mut terminal);
        let focused_before = app.focused_tab_id(&session_id);
        let stale_regions = app.agent_tab_regions.clone();
        let (other_tab, rect) = stale_regions
            .iter()
            .find(|(id, _)| *id != focused_before)
            .cloned()
            .expect("the windowed frame records a rect for the unfocused tab");

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        draw_frame(&mut app, &mut terminal);
        // Put clickable tab geometry back inside the maximized surface, so the
        // click really does reach the hit-test and the `windowed` gate is the
        // only thing standing in front of it. The windowed strip's own rect sits
        // above the surface now that it is one row tall.
        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");
        let rect = Rect::new(
            term.x + 1,
            term.y,
            rect.width.min(term.width.saturating_sub(1)),
            1,
        );
        app.agent_tab_regions = vec![(other_tab.clone(), rect)];
        let row = rect.y;
        let col = rect.x + rect.width / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), col, row));

        assert_eq!(
            app.focused_tab_id(&session_id),
            focused_before,
            "clicking inside the maximized agent must not switch to {other_tab} through a stale tab rect"
        );
    }

    /// The click-outside dismiss must keep working: it is the only way out of
    /// the maximized surface with the mouse.
    #[test]
    fn click_outside_maximized_agent_still_minimizes() {
        let mut app = test_app(default_bindings());
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");
        assert!(
            term.x > 0,
            "the maximized surface must leave a margin to click in"
        );

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, term.y));

        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "a click outside the maximized agent still minimizes it"
        );
    }

    /// The maximized TERMINAL surface falls through the same arm, so it shares
    /// the invisible-divider bug.
    #[test]
    fn click_inside_maximized_terminal_starts_no_resize_drag() {
        let mut app = test_app(default_bindings());
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let divider = app.mouse_layout.left.x + app.mouse_layout.left.width.saturating_sub(1);

        app.fullscreen_overlay = FullscreenOverlay::Terminal;
        draw_frame(&mut app, &mut terminal);

        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized terminal records its terminal area");
        let row = term.y + term.height / 2;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider, row));

        assert!(
            app.mouse_drag.is_none(),
            "a click inside the maximized terminal must not grab an invisible pane divider"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Terminal);
    }

    /// The maximized-surface guard must not turn dux into a client that
    /// swallows the events the agent was meant to receive. With the child in
    /// the alt screen with mouse reporting on, a wheel tick over the MAXIMIZED
    /// agent is still forwarded to it as an SGR report. `cat -v` echoes what it
    /// receives, so the child's own grid is the proof.
    #[test]
    fn wheel_over_maximized_agent_still_forwards_to_the_child() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let args = vec![
            "-c".to_string(),
            "stty raw -echo; printf '\\033[?1049h\\033[?1000h'; exec cat -v".to_string(),
        ];
        let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 24, 80, 100)
            .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.session_surface = SessionSurface::Agent;

        // Poll until the child's own escape sequences have been parsed, rather
        // than guessing a sleep.
        let mut ready = false;
        for _ in 0..400 {
            let provider = app
                .selected_terminal_surface_client()
                .expect("provider for selected session");
            if provider.is_alt_screen() && provider.has_mouse_mode() {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            ready,
            "the child never entered the alt screen with mouse reporting"
        );

        app.fullscreen_overlay = FullscreenOverlay::Agent;
        let mut terminal = test_terminal();
        draw_frame(&mut app, &mut terminal);
        let term = app
            .mouse_layout
            .focused_term
            .expect("the maximized surface records its terminal area");

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, term.x + 5, term.y + 3));

        let mut echoed = false;
        for _ in 0..400 {
            let rendered: String = app
                .selected_terminal_surface_client()
                .expect("provider for selected session")
                .snapshot()
                .cells
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect();
            // `cat -v` renders ESC as `^[`, so the SGR wheel report reads
            // `^[[<64;col;rowM` once the child has it.
            if rendered.contains("[<64;") {
                echoed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            echoed,
            "a wheel tick over the maximized agent must still reach the child as an SGR report"
        );
        assert_eq!(
            app.selected_terminal_surface_client()
                .expect("provider for selected session")
                .scrollback_offset(),
            0,
            "a forwarded wheel must not also scroll dux's own scrollback"
        );
    }

    /// Seed an attention flag on the selected session's focused tab so the
    /// `note_focused_agent_viewed` guard tests can assert whether it is cleared.
    fn seed_selected_attention(app: &mut App) -> String {
        let session_id = app
            .selected_session()
            .map(|s| s.id.clone())
            .expect("a selected session");
        let tab_id = app.focused_tab_id(&session_id);
        app.engine
            .needs_attention
            .insert(TabId::new(tab_id.clone()));
        tab_id
    }

    #[test]
    fn note_focused_agent_viewed_clears_in_center_agent_mode() {
        let (mut app, tab_id) = viewed_agent_app();

        app.note_focused_agent_viewed();

        assert!(
            !app.engine.tab_needs_attention(&tab_id),
            "looking at the agent's PTY in Center must clear its attention flag"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_in_diff_mode() {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Center;
        open_fake_diff(&mut app);
        app.active_terminal_id = None;

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "reading a diff must not suppress attention for the off-screen PTY"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_with_companion_focused() {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        // A companion terminal is focused, not the agent PTY.
        app.active_terminal_id = Some("term-1".to_string());
        app.session_surface = SessionSurface::Terminal;

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "a focused companion terminal is not the agent, so it must not clear"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_from_left_pane() {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Left;
        app.center_mode = CenterMode::Agent;
        app.active_terminal_id = None;

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "the Left pane having focus is not looking at the agent"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_while_terminal_unfocused() {
        let (mut app, tab_id) = viewed_agent_app();
        // The terminal window is not focused: viewing must not stamp.
        app.terminal_focus.on_focus_lost();

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "an unfocused terminal window must not clear the agent's attention flag"
        );
        assert!(
            app.engine.agent_viewed.is_empty(),
            "nothing should be stamped as viewed while the terminal is unfocused"
        );
    }

    #[test]
    fn note_focused_agent_viewed_does_not_clear_within_refocus_grace() {
        let (mut app, tab_id) = viewed_agent_app();
        // Default grace is 3 s; a fresh refocus is still inside it.
        app.terminal_focus.on_focus_lost();
        app.terminal_focus
            .on_focus_gained(std::time::Instant::now());

        app.note_focused_agent_viewed();

        assert!(
            app.engine.tab_needs_attention(&tab_id),
            "within the refocus grace the flag must stay visible"
        );
    }

    #[test]
    fn note_focused_agent_viewed_clears_after_refocus_grace() {
        let (mut app, tab_id) = viewed_agent_app();
        // Backdate the regain so the (default 3 s) grace has fully elapsed.
        app.terminal_focus.on_focus_lost();
        app.terminal_focus.on_focus_gained(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(4))
                .expect("the monotonic clock reads past the offset a test steps back"),
        );

        app.note_focused_agent_viewed();

        assert!(
            !app.engine.tab_needs_attention(&tab_id),
            "after the refocus grace elapses, viewing must clear the flag"
        );
    }

    #[test]
    fn note_focused_agent_viewed_clears_immediately_with_zero_grace() {
        let (mut app, tab_id) = viewed_agent_app();
        app.engine.config.ui.attention_grace_seconds = 0;
        app.terminal_focus.on_focus_lost();
        app.terminal_focus
            .on_focus_gained(std::time::Instant::now());

        app.note_focused_agent_viewed();

        assert!(
            !app.engine.tab_needs_attention(&tab_id),
            "with the grace disabled a refocus clears the flag immediately"
        );
    }

    /// A test app with an attention-flagged session selected in the center
    /// agent view, and that session's tab id.
    fn viewed_agent_app() -> (App, String) {
        let mut app = test_app(default_bindings());
        let tab_id = seed_selected_attention(&mut app);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.active_terminal_id = None;
        (app, tab_id)
    }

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
    fn availability_filters_the_loose_matches_too() {
        // `open pr` is nobody's phrase, so every hit is a loose one and the
        // gated command is among them.
        let app = test_app(default_bindings());
        assert_eq!(
            palette_names(&app, "open pr"),
            vec!["add-project", "new-terminal-for-project"],
            "without a pull request, open-current-pr is not offered at all"
        );

        let mut app = test_app(default_bindings());
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![crate::model::AgentPr::found(
                &PrInfo {
                    number: 42,
                    state: PrState::Merged,
                    title: "Demo PR".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "owner/repo".to_string(),
                    url: "https://github.com/owner/repo/pull/42".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );
        assert_eq!(
            palette_names(&app, "open pr"),
            vec!["open-current-pr", "add-project", "new-terminal-for-project"],
            "with one, it leads the loose matches"
        );
    }

    #[test]
    fn the_terminal_move_commands_are_hidden_while_no_terminal_runs() {
        const MOVES: [&str; 4] = [
            "move-terminal-up",
            "move-terminal-down",
            "move-terminal-top",
            "move-terminal-bottom",
        ];
        let moves_offered = |app: &App| -> Vec<&'static str> {
            palette_names(app, "move-terminal")
                .into_iter()
                .filter(|name| MOVES.contains(name))
                .collect()
        };

        let mut app = test_app(default_bindings());
        assert_eq!(moves_offered(&app), Vec::<&str>::new());

        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        assert_eq!(moves_offered(&app), MOVES);
    }

    #[test]
    fn any_row_animating_tracks_a_streaming_session() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.engine
            .sessions
            .push(filter_test_session("s1", "b1", "p1", Utc::now()));
        // Idle: nothing is animating, so the loop can stay on the lazy cadence.
        assert!(!app.any_row_animating());
        // Fresh PTY activity on the session-slot tab marks it streaming (working),
        // which drives the spinner and the working cue, so the loop must animate.
        app.engine
            .pty_activity
            .insert("s1-slot".to_string(), std::time::Instant::now());
        assert!(app.any_row_animating());
    }

    #[test]
    fn any_row_animating_tracks_a_running_terminal_even_while_quiet() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        assert!(!app.any_row_animating());
        // A terminal whose foreground is owned by an app is Running (its spinner
        // and state word animate) even with no output streaming, so the loop
        // must animate for it too, not only for PTY-streaming rows.
        add_shell_terminal(&mut app, Some("vim"));
        assert!(app.any_row_animating());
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

    #[test]
    fn move_agent_up_reorders_switches_to_manual_and_follows_the_selection() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.clear();
        app.engine
            .sessions
            .push(filter_test_session("s1", "b1", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s2", "b2", "p1", now));
        app.engine
            .sessions
            .push(filter_test_session("s3", "b3", "p1", now));
        app.engine.config.ui.agent_sort = "manual".to_string();
        app.rebuild_left_items();
        // Select the second agent (s2).
        app.selected_left = 1;
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s2"));

        app.move_selected_agent(crate::app::reorder::MoveDir::Up);

        // s2 moved above s1; s3 unchanged.
        let order: Vec<&str> = app.engine.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, vec!["s2", "s1", "s3"]);
        // Sorting switched to manual, and the selection follows the moved agent.
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(app.selected_session().map(|s| s.id.as_str()), Some("s2"));
    }

    #[test]
    fn move_terminal_down_reorders_switches_to_manual_and_follows_the_selection() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.agent_sort = "active".to_string();
        for id in ["term-1", "term-2", "term-3"] {
            add_terminal(&mut app, id, dux_core::model::TerminalOwner::Standalone);
        }
        app.reselect_left_terminal("term-1");

        app.move_selected_terminal(crate::app::reorder::MoveDir::Down);

        let terminals: Vec<LeftRow> = app
            .left_rows
            .iter()
            .filter(|row| matches!(row, LeftRow::Terminal(_)))
            .cloned()
            .collect();
        assert_eq!(
            terminals,
            ["term-2", "term-1", "term-3"].map(|id| LeftRow::Terminal(id.to_string())),
        );
        assert_eq!(app.engine.config.ui.agent_sort, "manual");
        assert_eq!(app.selected_terminal_row().as_deref(), Some("term-1"));
    }

    #[test]
    fn move_terminal_refuses_without_a_terminal_row_selected() {
        let mut app = test_app(default_bindings());
        app.engine.config.ui.agent_sort = "active".to_string();
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        add_terminal(
            &mut app,
            "term-2",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.reselect_left_session("session-1");

        app.move_selected_terminal(crate::app::reorder::MoveDir::Down);

        assert_eq!(app.engine.config.ui.agent_sort, "active", "nothing moved");
        assert!(
            app.status
                .text()
                .contains("Select a project or standalone terminal in the agents list"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn footer_hints_show_pr_only_for_center_focus_with_known_pr() {
        let mut app = test_app(default_bindings());
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![crate::model::AgentPr::found(
                &PrInfo {
                    number: 42,
                    state: PrState::Closed,
                    title: "Demo PR".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "owner/repo".to_string(),
                    url: "https://github.com/owner/repo/pull/42".to_string(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );

        let center_hints = app.footer_hints_for(crate::keybindings::HintContext::Center);
        let left_hints = app.footer_hints_for(crate::keybindings::HintContext::LeftSession);

        assert_eq!(center_hints.first().map(|hint| hint.1), Some("PR"));
        assert_eq!(center_hints.first().map(|hint| hint.0.as_str()), Some("p"));
        // The left pane still has its own hints; "no PR row" must be a claim
        // about a real hint bar, not about an empty one.
        assert!(
            !left_hints.is_empty(),
            "the left-session hint bar renders its own hints"
        );
        assert!(!left_hints.iter().any(|(_, desc)| *desc == "PR"));
    }

    #[test]
    fn footer_hints_hide_pr_without_known_pr() {
        let app = test_app(default_bindings());
        let center_hints = app.footer_hints_for(crate::keybindings::HintContext::Center);

        // Without a PR the center bar still carries its base hints; an empty
        // bar would satisfy the absence check while proving nothing.
        assert!(
            !center_hints.is_empty(),
            "the center hint bar renders its base hints"
        );
        assert!(!center_hints.iter().any(|(_, desc)| *desc == "PR"));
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

    /// An earlier lookup that answers after the later one already answered
    /// still opens nothing, whether the later one failed or its prompt was
    /// opened and closed.
    #[test]
    fn an_earlier_lookup_answering_after_the_later_one_opens_nothing() {
        let endings: [(&str, bool); 2] = [
            ("the later lookup failed", false),
            ("the later lookup's prompt was closed", true),
        ];
        for (what, later_succeeds) in endings {
            let mut app = test_app(default_bindings());
            let project = app.engine.projects[0].clone();
            let earlier = register_pr_lookup_op(&mut app, &project.name);
            let later = register_pr_lookup_op(&mut app, &project.name);

            let later_result = if later_succeeds {
                Ok(resolved_pull_request(&project, 43, "feature/later"))
            } else {
                Err("gh pr view failed".into())
            };
            app.engine
                .worker_tx
                .send(WorkerEvent::PullRequestResolved {
                    result: later_result,
                    status_op_id: Some(later),
                })
                .expect("send the later answer");
            app.drain_events();
            if later_succeeds {
                assert!(
                    matches!(app.prompt, PromptState::NameNewAgent { .. }),
                    "test premise: the later lookup opened its prompt, got {:?}",
                    app.prompt
                );
                app.handle_key(key(KeyCode::Esc)).expect("close the prompt");
            }
            assert!(
                matches!(app.prompt, PromptState::None),
                "test premise: nothing is open when {what}, got {:?}",
                app.prompt
            );

            app.engine
                .worker_tx
                .send(WorkerEvent::PullRequestResolved {
                    result: Ok(resolved_pull_request(&project, 41, "feature/earlier")),
                    status_op_id: Some(earlier),
                })
                .expect("send the earlier answer");
            app.drain_events();

            assert!(
                matches!(app.prompt, PromptState::None),
                "the earlier lookup must not open its prompt after {what}, got {:?}",
                app.prompt
            );
        }
    }

    /// A lookup that answers after the user opened another dialog leaves that
    /// dialog alone: the prompt is not theirs to open over any more.
    #[test]
    fn a_lookup_that_answers_over_a_dialog_leaves_it_alone() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let op_id = register_pr_lookup_op(&mut app, &project.name);
        app.prompt = PromptState::Command {
            input: TextInput::with_text("help".to_string()),
            selected: 0,
        };

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Ok(resolved_pull_request(&project, 42, "feature/second")),
                status_op_id: Some(op_id),
            })
            .expect("send the resolution");
        app.drain_events();

        assert!(
            matches!(app.prompt, PromptState::Command { .. }),
            "the dialog the user opened must stay, got {:?}",
            app.prompt
        );
    }

    /// A lookup that answers over the help overlay, the macro bar or a
    /// full-screen view leaves it alone: the prompt is not theirs to open.
    #[test]
    fn a_lookup_that_answers_over_an_overlay_leaves_it_alone() {
        type OpenOverlay = fn(&mut App);
        let overlays: [(&str, OpenOverlay); 3] = [
            ("the help overlay", |app| app.help_scroll = Some(0)),
            ("the macro bar", |app| {
                app.macro_bar = Some(crate::app::MacroBarState {
                    input: TextInput::new(),
                    selected: 0,
                    previous_input_target: InputTarget::None,
                });
            }),
            ("a full-screen view", |app| {
                app.fullscreen_overlay = crate::app::FullscreenOverlay::Terminal;
            }),
        ];
        for (what, open) in overlays {
            let mut app = test_app(default_bindings());
            let project = app.engine.projects[0].clone();
            let op_id = register_pr_lookup_op(&mut app, &project.name);
            open(&mut app);

            app.engine
                .worker_tx
                .send(WorkerEvent::PullRequestResolved {
                    result: Ok(resolved_pull_request(&project, 42, "feature/second")),
                    status_op_id: Some(op_id),
                })
                .expect("send the resolution");
            app.drain_events();

            assert!(
                matches!(app.prompt, PromptState::None),
                "the answer must not open its prompt over {what}, got {:?}",
                app.prompt
            );
        }
    }

    /// The record of the lookup this screen started last is spent once its own
    /// answer has been handled, so it never outlives what it describes.
    #[test]
    fn the_lookup_an_answer_belongs_to_is_forgotten_once_handled() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let op_id = register_pr_lookup_op(&mut app, &project.name);
        assert_eq!(
            app.pending_pr_lookup_op,
            crate::app::PrLookupWait::ThisScreen(op_id.clone())
        );

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestResolved {
                result: Err("gh pr view failed".into()),
                status_op_id: Some(op_id),
            })
            .expect("send the failure");
        app.drain_events();

        assert_eq!(
            app.pending_pr_lookup_op,
            crate::app::PrLookupWait::Nothing,
            "the lookup that answered must not stay the one awaited: {:?}",
            app.pending_pr_lookup_op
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
    fn mouse_click_project_browser_row_selects_then_double_click_opens_entry() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let child = root.join("child");
        std::fs::create_dir_all(&child).expect("child dir");
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: vec![crate::app::BrowserEntry {
                path: child.clone(),
                label: "child/".to_string(),
                is_git_repo: false,
                is_parent: false,
            }],
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        install_browser_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 6));
        assert!(matches!(
            app.prompt,
            PromptState::BrowseProjects { selected: 0, .. }
        ));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 6));
        match &app.prompt {
            PromptState::BrowseProjects {
                current_dir,
                loading,
                selected,
                ..
            } => {
                assert_eq!(current_dir, &child);
                assert!(*loading);
                assert_eq!(*selected, 0);
            }
            _ => panic!("expected browse projects prompt"),
        }
    }

    #[test]
    fn mouse_click_resource_monitor_parent_row_toggles_expansion() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ResourceMonitor {
            rows: vec![
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: "dux".into(),
                    pid: Some(1),
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                },
                ResourceStats {
                    id: Some("s1".into()),
                    kind: ResourceKind::Agent,
                    label: "Agent".into(),
                    pid: Some(100),
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 3,
                    children: vec![
                        ProcessInfo {
                            name: "node".into(),
                            pid: 101,
                            cpu_percent: 3.0,
                            rss_bytes: 512,
                            is_root: false,
                        },
                        ProcessInfo {
                            name: "claude".into(),
                            pid: 102,
                            cpu_percent: 2.0,
                            rss_bytes: 256,
                            is_root: false,
                        },
                    ],
                },
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Total,
                    label: "TOTAL".into(),
                    pid: None,
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 4,
                    children: Vec::new(),
                },
            ],
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        install_resource_monitor_overlay(&mut app, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 7));

        match &app.prompt {
            PromptState::ResourceMonitor {
                selected_row,
                expanded,
                ..
            } => {
                assert_eq!(*selected_row, 1);
                assert!(expanded.contains(&100), "agent row should expand on click");
            }
            other => panic!("expected resource monitor prompt, got {other:?}"),
        }
    }

    /// Clicking a LEAF row must not expand it: its `children` holds only the
    /// root itself, so expanding would show a duplicate of the row just clicked.
    #[test]
    fn mouse_click_resource_monitor_leaf_row_does_not_expand() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ResourceMonitor {
            rows: vec![
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: "dux".into(),
                    pid: Some(1),
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                },
                ResourceStats {
                    id: Some("s1".into()),
                    kind: ResourceKind::Agent,
                    label: "Agent".into(),
                    pid: Some(100),
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 1,
                    // The collector always includes the root, so this is what a
                    // leaf target actually looks like on the wire.
                    children: vec![ProcessInfo {
                        name: "claude".into(),
                        pid: 100,
                        cpu_percent: 5.0,
                        rss_bytes: 1024,
                        is_root: true,
                    }],
                },
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Total,
                    label: "TOTAL".into(),
                    pid: None,
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 2,
                    children: Vec::new(),
                },
            ],
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        install_resource_monitor_overlay(&mut app, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 7));

        match &app.prompt {
            PromptState::ResourceMonitor {
                selected_row,
                expanded,
                ..
            } => {
                assert_eq!(*selected_row, 1, "the click still selects the row");
                assert!(
                    !expanded.contains(&100),
                    "a leaf row must not expand: its only child is itself"
                );
            }
            other => panic!("expected resource monitor prompt, got {other:?}"),
        }
    }

    #[test]
    fn resource_monitor_wheel_moves_selection_and_keeps_it_visible() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ResourceMonitor {
            rows: (0..10)
                .map(|index| ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: format!("row {index}"),
                    pid: None,
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                })
                .collect(),
            scroll_offset: 0,
            selected_row: 4,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        install_resource_monitor_overlay(&mut app, 10);

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 15, 8));

        match &app.prompt {
            PromptState::ResourceMonitor {
                selected_row,
                scroll_offset,
                ..
            } => {
                assert_eq!(*selected_row, 7);
                assert_eq!(*scroll_offset, 2);
            }
            other => panic!("expected resource monitor prompt, got {other:?}"),
        }
    }

    #[test]
    fn debug_input_wheel_scrolls_without_logging_then_click_logs_coordinates() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::DebugInput {
            lines: (0..5)
                .map(|index| Line::raw(format!("event {index}")))
                .collect(),
            scroll_offset: 0,
        };

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 12, 7));
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 5);
        assert_eq!(*scroll_offset, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 12, 7));
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 6);
        assert_eq!(*scroll_offset, 6);
        let recorded = lines.last().expect("mouse event line").to_string();
        assert!(recorded.contains("Down(Left)"));
        assert!(recorded.contains("col=12 row=7"));

        // The same gestures as raw SGR reports through the debugger's own
        // reader (1-based on the wire).
        app.prompt = PromptState::DebugInput {
            lines: (0..5)
                .map(|index| Line::raw(format!("event {index}")))
                .collect(),
            scroll_offset: 0,
        };
        app.record_debug_input_bytes(b"\x1b[<65;13;8M");
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 5);
        assert_eq!(*scroll_offset, 3);
        app.record_debug_input_bytes(b"\x1b[<0;13;8M");
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 6);
        assert_eq!(*scroll_offset, 6);
        let recorded = lines.last().expect("mouse event line").to_string();
        assert!(recorded.contains("Down(Left)"));
        assert!(recorded.contains("col=12 row=7"));
    }

    #[test]
    fn mouse_click_browser_search_input_moves_cursor_and_edits_filter() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: PathBuf::from(&app.engine.projects[0].path),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::with_text("child".to_string()),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        install_browser_overlay(&mut app, 0);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 19, 4));
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                filter, searching, ..
            } => {
                assert_eq!(filter.text, "chXild");
                assert_eq!(filter.cursor, 3);
                assert!(*searching);
            }
            other => panic!("expected browse projects prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_browser_path_input_moves_cursor_and_edits_path() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: PathBuf::from(&app.engine.projects[0].path),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text("abcd".to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };
        install_browser_overlay(&mut app, 0);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 4));
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects { path_input, .. } => {
                assert_eq!(path_input.text, "aXbcd");
                assert_eq!(path_input.cursor, 2);
            }
            other => panic!("expected browse projects prompt, got {other:?}"),
        }
    }

    #[test]
    fn project_browser_typed_enter_failure_opens_modal_and_restores_path() {
        // A folder INSIDE an existing repository must open the failure modal
        // (with the root-naming message from the shared engine gate), never
        // the adopt-a-folder prompt; dismissing it restores the typed path.
        // (A plain non-repo folder now opens ConfirmInitRepo instead; see
        // project_browser_plain_folder_opens_init_repo_prompt.)
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let outside = tempdir().expect("outside tempdir");
        let run = |args: &[&str]| {
            assert!(
                dux_core::test_git::fixture_git()
                    .args(args)
                    .current_dir(outside.path())
                    .output()
                    .expect("spawn git")
                    .status
                    .success()
            );
        };
        run(&["init", "-q"]);
        let typed = outside.path().join("subdir");
        std::fs::create_dir_all(&typed).expect("typed dir");
        app.prompt = PromptState::BrowseProjects {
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

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::AddProjectFailed { message, .. } => {
                assert!(
                    message.contains("is inside the git repository at"),
                    "the modal must name the enclosing root, got: {message}"
                );
                let chips: Vec<&str> = message
                    .segments()
                    .expect("built from parts")
                    .iter()
                    .filter_map(|segment| match segment {
                        dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                        dux_core::prose::ProseSegment::Text(_) => None,
                    })
                    .collect();
                assert!(
                    chips.contains(&typed.to_string_lossy().as_ref()),
                    "the folder is a chip, got {chips:?}"
                );
            }
            other => panic!("expected add-project failure modal, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                editing_path,
                path_input,
                ..
            } => {
                assert!(*editing_path);
                assert_eq!(path_input.text, typed.to_string_lossy());
            }
            other => panic!("expected browser prompt restored, got {other:?}"),
        }
    }

    /// Esc after confirming a folder abandons the check: when the answer
    /// lands, no dialog opens and nothing is added.
    #[test]
    fn escaping_a_browser_check_abandons_its_answer() {
        let mut app = test_app(default_bindings());
        let outside = tempdir().expect("outside tempdir");
        app.prompt = browser_typing(&app, outside.path());

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(
            matches!(
                app.prompt,
                PromptState::BrowseProjects {
                    editing_path: false,
                    ..
                }
            ),
            "the abandoned answer opened {:?}",
            app.prompt
        );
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

    /// A completion asked for an editor since closed does not reach the one
    /// opened after it, even when the text is the same.
    #[test]
    fn a_closed_path_editors_completion_does_not_reach_the_next_one() {
        let mut app = test_app(default_bindings());
        let root = tempdir().expect("root");
        std::fs::create_dir_all(root.path().join("alpha")).expect("alpha");
        let typed = format!("{}/", root.path().display());
        let mut browser = browser_typing(&app, root.path());
        if let PromptState::BrowseProjects { path_input, .. } = &mut browser {
            path_input.set_text(typed.clone());
        }
        app.prompt = browser;

        // A Tab before the candidates land asks for the first to be applied.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        app.reset_project_browser_path_editor();
        if let PromptState::BrowseProjects {
            editing_path,
            path_input,
            ..
        } = &mut app.prompt
        {
            *editing_path = true;
            path_input.set_text(typed.clone());
        }
        app.refresh_path_editor_completions();
        crate::app::test_support::finish_ui_jobs(&mut app);

        let PromptState::BrowseProjects { path_input, .. } = &app.prompt else {
            panic!("expected the browser");
        };
        assert_eq!(path_input.text, typed, "the closed editor's Tab applied");
    }

    /// A lookup that cannot start leaves nothing behind for the next one to
    /// wait on.
    #[test]
    fn a_path_completion_that_cannot_start_is_let_go() {
        let mut app = test_app(default_bindings());
        let root = tempdir().expect("root");
        app.prompt = browser_typing(&app, root.path());

        crate::app::ui_jobs::fail_next_quiet_spawn();
        app.refresh_path_editor_completions();

        assert!(app.path_completion.ask.is_none());
    }

    /// The new agent's create follows the project as it is when git answers,
    /// not as it was when the name was confirmed.
    #[test]
    fn a_new_agent_create_reads_the_project_again_when_git_answers() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);
        app.prompt = name_new_agent_prompt(&app, "reuse-me");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.engine.projects[0].leading_branch = Some("changed-meanwhile".to_string());
        crate::app::test_support::finish_ui_jobs(&mut app);

        let PromptState::ConfirmUseExistingBranch {
            request: CreateAgentRequest::NewProject { project, .. },
            ..
        } = &app.prompt
        else {
            panic!("expected the attach question, got {:?}", app.prompt);
        };
        assert_eq!(project.leading_branch.as_deref(), Some("changed-meanwhile"));
    }

    /// A project removed while git was asked takes the create with it, out
    /// loud.
    #[test]
    fn a_new_agent_create_for_a_project_since_removed_says_so() {
        let mut app = test_app(default_bindings());
        app.prompt = name_new_agent_prompt(&app, "fresh-name");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.engine.projects.clear();
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(
            app.status.text().contains("is no longer in the workspace"),
            "{}",
            app.status.text()
        );
    }

    /// A question a worker's answer would raise is not put over a pane the
    /// user is typing into: it is dropped, and the status line says so.
    #[test]
    fn a_workers_question_does_not_open_over_an_interactive_pane() {
        let mut app = test_app(default_bindings());
        let repo_path = PathBuf::from(&app.engine.projects[0].path);
        run_git(&repo_path, &["branch", "reuse-me"]);
        app.prompt = name_new_agent_prompt(&app, "reuse-me");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.input_target = InputTarget::Agent;
        crate::app::test_support::finish_ui_jobs(&mut app);

        assert!(matches!(app.prompt, PromptState::None), "{:?}", app.prompt);
        assert!(
            app.status
                .text()
                .contains("a pane is taking your keystrokes"),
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
    fn project_browser_typed_enter_duplicate_failure_restores_path() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(root.to_string_lossy().to_string()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);

        match &app.prompt {
            PromptState::AddProjectFailed { message, .. } => {
                assert!(message.contains("already registered"));
            }
            other => panic!("expected add-project failure modal, got {other:?}"),
        }
    }

    #[test]
    fn added_project_appears_in_workspace_after_save_completes() {
        let mut app = test_app(default_bindings());
        let project_dir = app.engine.paths.root.join("second-project");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        init_test_repo(&project_dir);

        app.add_project(project_dir.to_string_lossy().as_ref(), String::new());

        crate::app::test_support::finish_ui_jobs(&mut app);
        drain_until(&mut app, "added project status", |app| {
            app.status
                .text()
                .contains("Added project \"second-project\" to workspace")
        });

        // Flat model: an agent-less project is not a selectable sidebar row, so
        // adding one no longer moves the selection. It joins the workspace and
        // becomes reachable once it has an agent (or via the project chooser).
        let added = app
            .engine
            .projects
            .iter()
            .find(|p| p.name == "second-project")
            .expect("added project present in workspace");
        assert_eq!(
            PathBuf::from(&added.path).canonicalize().unwrap(),
            project_dir.canonicalize().unwrap()
        );
    }

    #[test]
    fn project_browser_typed_arrows_select_and_tab_applies_completion() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        let alpha = root.join("alpha");
        let alpine = root.join("alpine");
        std::fs::create_dir_all(&alpha).expect("alpha dir");
        std::fs::create_dir_all(&alpine).expect("alpine dir");
        std::fs::create_dir_all(alpha.join("child")).expect("child dir");
        let typed = root.join("al").to_string_lossy().to_string();
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.clone()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_completions,
                tab_index,
                ..
            } => {
                assert_eq!(tab_completions.len(), 2);
                assert_eq!(*tab_index, 0);
                assert_eq!(path_input.text, typed);
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_index,
                ..
            } => {
                assert_eq!(*tab_index, 1);
                assert_eq!(path_input.text, typed);
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_completions,
                tab_index,
                ..
            } => {
                assert!(
                    path_input.text.ends_with("alpha/") || path_input.text.ends_with("alpine/")
                );
                assert_eq!(*tab_index, 0);
                if path_input.text.ends_with("alpha/") {
                    assert_eq!(tab_completions.len(), 1);
                    assert!(tab_completions[0].ends_with("child/"));
                }
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
    }

    /// The completions are read on a worker: a Tab pressed before they land
    /// still completes the path, with the first candidate, once they do.
    #[test]
    fn project_browser_tab_before_the_completions_land_applies_the_first() {
        let mut app = test_app(default_bindings());
        let root = PathBuf::from(&app.engine.projects[0].path);
        std::fs::create_dir_all(root.join("alpha")).expect("alpha dir");
        let typed = root.join("alp").to_string_lossy().to_string();
        app.prompt = PromptState::BrowseProjects {
            purpose: crate::app::BrowsePurpose::AddProject,
            current_dir: root.clone(),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: true,
            path_input: TextInput::with_text(typed.clone()),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        let PromptState::BrowseProjects { path_input, .. } = &app.prompt else {
            panic!("expected browser prompt");
        };
        assert_eq!(path_input.text, typed, "nothing applied before the answer");

        crate::app::test_support::finish_ui_jobs(&mut app);
        let PromptState::BrowseProjects { path_input, .. } = &app.prompt else {
            panic!("expected browser prompt");
        };
        assert!(path_input.text.ends_with("alpha/"), "{}", path_input.text);
    }

    #[test]
    fn project_browser_typed_up_down_select_completions_without_applying() {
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
            tab_completions: vec!["/tmp/demo/".to_string(), "/tmp/demo-two/".to_string()],
            tab_index: 1,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        };

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        crate::app::test_support::finish_ui_jobs(&mut app);
        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_index,
                ..
            } => {
                assert_eq!(*tab_index, 0);
                assert_eq!(path_input.text, "/tmp/demo");
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::BrowseProjects {
                path_input,
                tab_completions,
                tab_index,
                ..
            } => {
                assert_eq!(tab_completions.len(), 2);
                assert_eq!(*tab_index, 1);
                assert_eq!(path_input.text, "/tmp/demo");
            }
            other => panic!("expected browser prompt, got {other:?}"),
        }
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

    /// A double-click is a click plus a confirm, and the click half already
    /// refuses a row an agent holds. The confirm half has to refuse it too:
    /// otherwise the second click opens a destructive confirmation for
    /// whatever was selected BEFORE, which is a different worktree entirely
    /// and one the user never pointed at.
    #[test]
    fn mouse_double_click_on_a_held_worktree_row_confirms_nothing() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let entry = |name: &str, agent: Option<&str>| dux_core::worktree_manager::ManagedWorktree {
            path: PathBuf::from(format!("/tmp/worktrees/demo/{name}")),
            label: name.to_string(),
            branch: Some(name.to_string()),
            dirty: dux_core::worktree_manager::DirtyState::Clean,
            attached_session_id: agent.map(str::to_string),
            being_removed: false,
            busy: None,
        };
        let entries = vec![entry("free", None), entry("held", Some("session-1"))];
        let rows = crate::app::manage_worktree_visual_rows(
            &entries,
            &[],
            crate::app::Listing::Loaded,
            None,
        );
        let held_row = rows
            .iter()
            .position(|r| matches!(r, crate::app::ManageWorktreeVisualRow::Entry(1)))
            .expect("a held worktree is listed, not hidden");
        app.prompt = PromptState::ManageWorktrees(crate::app::ManageWorktreesPrompt {
            return_to: None,
            project,
            entries,
            leftovers: Vec::new(),
            loading: false,
            selected: Some(crate::app::ManagerSelection::Worktree(0)),
            error: None,
        });
        app.overlay_layout.active = OverlayMouseLayout::ManageWorktrees {
            list: Rect::new(10, 5, 60, 12),
            items: rows.len(),
            offset: 0,
        };

        let y = 5 + usize_to_u16_wrapping(held_row);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, y));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, y));

        match &app.prompt {
            PromptState::ManageWorktrees(prompt) => assert_eq!(
                prompt.selected,
                Some(crate::app::ManagerSelection::Worktree(0)),
                "the free row stays selected and nothing was confirmed"
            ),
            other => panic!("no confirmation may open from a held row, got {other:?}"),
        }
    }

    // Mouse-down on a modal button arms the press but does not fire the
    // action: the activation lives on mouse-up so that dragging off the
    // button cancels the click (universal GUI convention).
    #[test]
    fn prompt_mouse_down_on_button_arms_pressed_state_without_firing() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Click inside the Kill button (cols 52..68, row 10..13).
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));

        assert!(matches!(app.prompt, PromptState::ConfirmKillRunning(_)));
        assert_eq!(
            app.pressed_button,
            Some(PressedButton {
                target: ButtonPressedTarget::ConfirmKillConfirm,
                inside: true,
            })
        );
    }

    #[test]
    fn prompt_mouse_up_inside_pressed_button_fires_action() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Click Cancel: deterministically returns to the prior
        // KillRunning prompt regardless of running-process state.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 11));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 11));

        assert!(matches!(app.prompt, PromptState::KillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_drag_outside_clears_inside_flag() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        // Drag far outside the modal: coordinate (0, 0) is well outside
        // either button rect.
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));

        assert_eq!(
            app.pressed_button,
            Some(PressedButton {
                target: ButtonPressedTarget::ConfirmKillConfirm,
                inside: false,
            })
        );
    }

    #[test]
    fn prompt_mouse_up_outside_pressed_button_does_not_fire() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 0, 0));

        assert!(matches!(app.prompt, PromptState::ConfirmKillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_drag_back_inside_re_arms_action() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Press Cancel, drag out, drag back in, release: the press
        // re-arms when the cursor returns to the original button so the
        // action fires on Up.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 11));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 35, 11));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 11));

        assert!(matches!(app.prompt, PromptState::KillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_up_on_sibling_button_does_not_fire() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        // Press Kill, release on Cancel: neither fires.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 11));

        assert!(matches!(app.prompt, PromptState::ConfirmKillRunning(_)));
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_keystroke_clears_pressed_state() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        assert!(app.pressed_button.is_some());

        // Any key event during a held press cancels the press so the
        // visual highlight does not outlive its trigger.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_modal_close_clears_pressed_state_via_watchdog() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmKillRunning(confirm_kill_running_prompt());
        install_confirm_kill_running_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 55, 11));
        assert!(app.pressed_button.is_some());

        // Modal closes via some other path (e.g. a non-prompt action). The
        // next mouse event should drop the stale press without firing
        // anything.
        app.prompt = PromptState::None;
        app.overlay_layout.active = OverlayMouseLayout::None;
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 55, 11));

        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn prompt_mouse_down_on_checkbox_still_fires_on_down() {
        // Non-button targets (text inputs, list rows, checkboxes) keep their
        // on-Down behavior so users get immediate feedback for cursor moves and
        // toggles.
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);
        install_confirm_delete_overlay(&mut app);

        // Click the checkbox at (30, 7): install_confirm_delete_overlay
        // places the checkbox at (24, 7, 44, 1).
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 7));

        match &app.prompt {
            PromptState::ConfirmDeleteAgent {
                offer: crate::app::DeleteBranchOffer::Pending,
                delete_branch: Some(false),
                delete_worktree,
                ..
            } => {
                assert!(*delete_worktree, "checkbox toggles on mouse-down");
            }
            other => panic!("expected delete prompt, got {other:?}"),
        }
        assert_eq!(app.pressed_button, None);
    }

    #[test]
    fn mouse_click_quit_dialog_buttons_cancel_or_exit() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };
        install_confirm_quit_overlay(&mut app);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 10));
        let should_quit = app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 10));
        assert!(!should_quit);
        assert!(matches!(app.prompt, PromptState::None));

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Confirm,
        };
        install_confirm_quit_overlay(&mut app);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 53, 10));
        let should_quit = app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 53, 10));
        assert!(should_quit);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn shift_tab_toggles_confirm_quit_selection() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmQuit {
            agent_count: 1,
            terminal_count: 0,
            attached: Vec::new(),
            focus: ConfirmFocus::Cancel,
        };

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match app.prompt {
            PromptState::ConfirmQuit { focus, .. } => assert_eq!(
                focus,
                ConfirmFocus::Confirm,
                "Shift-Tab should move focus to Quit"
            ),
            other => panic!("expected quit confirmation, got {other:?}"),
        }
    }

    /// The quit confirmation counts running agents, not their tabs: one agent
    /// with three live tabs is one agent.
    #[test]
    fn the_quit_prompt_counts_one_agent_however_many_tabs_it_lives_in() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::PathBuf::from(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let (command, args) = ("/bin/sh", vec!["-c".to_string(), "sleep 5".to_string()]);
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        for tab_id in ["tab-1", "tab-2"] {
            insert_extra_tab(&mut app, &session_id, tab_id);
        }
        for tab_id in [slot_tab, "tab-1".to_string(), "tab-2".to_string()] {
            let provider = PtyClient::spawn(command, &args, &worktree, 24, 80, 1_000)
                .expect("spawn test agent");
            app.engine.providers.insert(TabId::new(tab_id), provider);
        }

        let should_quit = app
            .handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
            .expect("handle quit");

        assert!(!should_quit);
        match &app.prompt {
            PromptState::ConfirmQuit { agent_count, .. } => assert_eq!(
                *agent_count, 1,
                "three live tabs of one agent are one running agent"
            ),
            other => panic!("the quit confirmation did not open: {other:?}"),
        }
    }

    #[test]
    fn quit_prompt_counts_running_companion_terminals_and_agents() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let (command, args) = ("/bin/sh", vec!["-c".to_string(), "sleep 5".to_string()]);
        let provider =
            PtyClient::spawn(command, &args, worktree, 24, 80, 1_000).expect("spawn test agent");
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), provider);
        // Insert a companion terminal to simulate a running terminal.
        let term_client =
            PtyClient::spawn(command, &args, worktree, 24, 80, 1_000).expect("spawn test terminal");
        app.engine.companion_terminals.insert(
            "term-test".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(session_id),
                label: "test".to_string(),
                foreground_cmd: None,
                client: term_client,
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        crate::app::test_support::lost_while_looking_from_a_browser(&app, &slot_tab, "s-any");

        let should_quit = app
            .handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
            .expect("handle quit");

        assert!(!should_quit);
        match &app.prompt {
            PromptState::ConfirmQuit {
                agent_count,
                terminal_count,
                attached,
                ..
            } => {
                assert_eq!(*agent_count, 1);
                assert_eq!(*terminal_count, 1);
                assert_eq!(attached.len(), 1, "the browser in the way is named");
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
            }
            _ => panic!("expected quit confirmation"),
        }

        // Another device comes into the way behind the open dialog: confirming
        // asks again, naming both, and quits only once nobody new is in the way.
        app.engine.attachments.register(
            "second-browser",
            dux_core::attachments::ConnectionFacts {
                surface: dux_core::attachments::Surface::Browser,
                device: Some("Safari".to_string()),
                address: Some("10.0.0.8".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        crate::app::test_support::lose_a_driver(
            &app,
            "second-browser",
            dux_core::attachments::Target {
                kind: dux_core::attachments::TargetKind::Tab,
                id: slot_tab.clone(),
                agent: None,
            },
        );
        if let PromptState::ConfirmQuit { focus, .. } = &mut app.prompt {
            *focus = ConfirmFocus::Confirm;
        }
        assert!(
            !app.resolve_confirm_quit(ConfirmAnswer::Confirm),
            "asked again"
        );
        match &app.prompt {
            PromptState::ConfirmQuit {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 2);
                assert_eq!(*focus, ConfirmFocus::Cancel, "focus is back on Cancel");
            }
            _ => panic!("the quit confirmation stays open"),
        }
        assert!(
            app.resolve_confirm_quit(ConfirmAnswer::Confirm),
            "nobody new since"
        );
    }

    #[test]
    fn retarget_prompt_still_opens_in_retarget_mode() {
        // Opening the ctrl+p retarget prompt (as opposed to the new-agent-tab
        // picker) must use ChangeAgentProviderMode::Retarget.
        let mut app = test_app(default_bindings());
        app.open_change_agent_provider_prompt();
        match &app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                assert_eq!(prompt.mode, ChangeAgentProviderMode::Retarget);
            }
            other => panic!("expected change-agent-provider prompt, got {other:?}"),
        }
    }

    #[test]
    fn new_tab_picker_opens_modal_with_project_default_preselected() {
        let mut app = test_app(default_bindings());
        // test_app seeds project-1 with default_provider "codex".
        app.open_new_tab_provider_prompt()
            .expect("open new-agent-tab picker");
        match &app.prompt {
            PromptState::ChangeAgentProvider(prompt) => {
                assert_eq!(prompt.mode, ChangeAgentProviderMode::NewTab);
                let preselected = &prompt.options[prompt.selected];
                assert_eq!(preselected.provider.as_str(), "codex");
            }
            other => panic!("expected new-agent-tab picker prompt, got {other:?}"),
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

    #[test]
    fn new_tab_picker_at_cap_reports_and_does_not_open() {
        let mut app = test_app(default_bindings());
        // The slot tab is a row like any other, so the agent starts at one tab
        // of the cap. Persist it the way a real creation does, or the count the
        // picker reads is a zero no agent ever has.
        let session = app.engine.sessions[0].clone();
        app.engine.session_store.create_session(&session).unwrap();

        // Under the cap: one stored tab against a cap of two leaves room, so the
        // picker opens.
        app.engine.config.ui.agent_tabs_max = 2;
        app.open_new_tab_provider_prompt()
            .expect("open handler below the cap");
        assert!(
            matches!(app.prompt, PromptState::ChangeAgentProvider(_)),
            "one tab against a cap of two leaves room for another"
        );
        app.prompt = PromptState::None;

        // At the cap: a second stored tab against the same cap of two refuses,
        // and says the true count.
        app.engine
            .session_store
            .insert_agent_tab(&dux_core::model::AgentTab {
                id: "tab-2".to_string(),
                session_id: session.id.clone(),
                provider: dux_core::model::ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            })
            .expect("store the second tab");
        assert_eq!(
            app.engine
                .session_store
                .count_agent_tabs(&session.id)
                .unwrap(),
            2
        );

        app.open_new_tab_provider_prompt()
            .expect("open handler returns Ok even when it refuses");

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.text().contains("maximum") && app.status.text().contains('2'),
            "expected a keyed cap-reached error, got: {}",
            app.status.text()
        );
    }

    #[test]
    fn launch_companion_terminal_sets_runtime_state_and_opens_the_dock() {
        let mut app = test_app(default_bindings());
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.show_companion_terminal();

        // The pane launches the shell and streams its prompt, which is the big
        // and unmistakable change a confirmation is not owed for.
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "the launch announced itself"
        );
        assert_eq!(
            app.selected_companion_terminal_status(),
            CompanionTerminalStatus::Running
        );
        assert_eq!(app.engine.companion_terminals.len(), 1);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.focus, FocusPane::Center);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the terminal opens windowed in the agent's dock"
        );
    }

    #[test]
    fn multiple_terminals_per_session() {
        let mut app = test_app(default_bindings());
        let before = app.status.most_recent_tui().map(|(_, text)| text);

        app.show_companion_terminal();
        let first_id = app.active_terminal_id.clone().unwrap();

        // Close overlay, launch another.
        app.fullscreen_overlay = FullscreenOverlay::None;
        app.input_target = InputTarget::None;
        app.session_surface = SessionSurface::Agent;

        app.show_companion_terminal();
        let second_id = app.active_terminal_id.clone().unwrap();

        // Neither launch announces itself: both stream into the pane.
        assert_eq!(
            app.status.most_recent_tui().map(|(_, text)| text),
            before,
            "a launch announced itself"
        );
        assert_ne!(first_id, second_id);
        assert_eq!(
            app.dock_terminal_ids("session-1"),
            vec![first_id, second_id],
            "both terminals sit in the agent's dock, in the order they opened"
        );
        assert!(
            app.left_terminals.is_empty(),
            "an agent's own terminals are not rows of the agents list"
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

    #[test]
    fn ctrl_g_enters_fullscreen_from_the_center_pane() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.engine.providers.insert(
            TabId::new("session-1-slot"),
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

        // Ctrl+g from non-interactive center pane should enter interactive mode.
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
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
    fn close_top_overlay_closes_terminal_overlay() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        app.fullscreen_overlay = FullscreenOverlay::Terminal;

        let closed = app.close_top_overlay();
        assert!(closed);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(
            app.focus,
            FocusPane::Center,
            "closing the overlay keeps focus on the terminal's part"
        );
        assert_eq!(app.engine.companion_terminals.len(), 1);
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

    #[test]
    fn header_running_terminal_count() {
        let mut app = test_app(default_bindings());

        assert_eq!(app.running_companion_terminal_count(), 0);

        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let (command, args) = ("/bin/sh", vec!["-c".to_string(), "sleep 2".to_string()]);
        let client = PtyClient::spawn(command, &args, worktree, 24, 80, 1_000).expect("spawn");
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(session_id),
                label: "test".to_string(),
                foreground_cmd: None,
                client,
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        assert_eq!(app.running_companion_terminal_count(), 1);
    }

    #[test]
    fn show_or_open_first_terminal_spawns_when_none_exist() {
        let mut app = test_app(default_bindings());

        assert!(app.engine.companion_terminals.is_empty());

        app.show_or_open_first_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(
            app.fullscreen_overlay,
            FullscreenOverlay::None,
            "the terminal opens windowed in the agent's dock"
        );
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn show_or_open_first_terminal_reuses_existing() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        let first_id = app.active_terminal_id.clone().unwrap();
        assert_eq!(app.engine.companion_terminals.len(), 1);

        // Close overlay to simulate returning to normal view.
        app.fullscreen_overlay = FullscreenOverlay::None;
        app.input_target = InputTarget::None;
        app.session_surface = SessionSurface::Agent;

        // Now use the "open first" method: it should reuse, not spawn.
        app.show_or_open_first_terminal();

        assert_eq!(
            app.engine.companion_terminals.len(),
            1,
            "no new terminal spawned"
        );
        assert_eq!(app.active_terminal_id.as_deref(), Some(first_id.as_str()));
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.focus, FocusPane::Center);
    }

    #[test]
    fn show_or_open_first_terminal_returns_to_the_docks_active_terminal() {
        let mut app = test_app(default_bindings());

        app.show_companion_terminal();
        let first_id = app.active_terminal_id.clone().unwrap();
        app.show_companion_terminal();
        let second_id = app.active_terminal_id.clone().unwrap();
        assert_ne!(first_id, second_id);

        // Back on the agent: the dock comes back on the terminal it last showed.
        app.session_surface = SessionSurface::Agent;
        app.show_or_open_first_terminal();
        assert_eq!(app.active_terminal_id.as_deref(), Some(second_id.as_str()));

        // With no terminal remembered, the dock opens on its first terminal.
        app.dock_active.clear();
        app.session_surface = SessionSurface::Agent;
        app.show_or_open_first_terminal();
        assert_eq!(app.active_terminal_id.as_deref(), Some(first_id.as_str()));
        assert_eq!(
            app.engine.companion_terminals.len(),
            2,
            "still two terminals"
        );
    }

    #[test]
    fn spawn_terminal_for_selected_terminal_creates_a_sibling_for_its_owner() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-project",
            dux_core::model::TerminalOwner::Project("project-1".to_string()),
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-project");

        app.spawn_terminal_for_selected_terminal();

        let new_id = app
            .active_terminal_id
            .clone()
            .expect("a terminal on screen");
        assert_ne!(new_id, "term-project", "a new terminal was created");
        assert_eq!(
            app.engine.companion_terminals[&new_id].owner,
            dux_core::model::TerminalOwner::Project("project-1".to_string()),
            "the sibling belongs to the selected terminal's project"
        );
        assert_eq!(app.session_surface, SessionSurface::Terminal);
    }

    #[test]
    fn new_companion_terminal_warns_with_nothing_selected() {
        let mut app = test_app(default_bindings());

        // Deselect everything: no left item at this index.
        app.selected_left = usize::MAX;

        app.new_companion_terminal();

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Warning,
            "should show yellow warning, not red error"
        );
        assert!(app.status.text().contains("Select an agent first"));
        assert!(
            app.engine.companion_terminals.is_empty(),
            "no terminal should be spawned"
        );
    }

    /// `new_companion_terminal` is agent-scoped: with a NON-agent row (the
    /// Inactive toggle) selected it warns and spawns nothing, rather than
    /// guessing a project terminal.
    #[test]
    fn new_companion_terminal_warns_on_inactive_toggle_row() {
        let mut app = test_app(default_bindings());
        // The seeded session is Detached, so the list has an Inactive toggle row.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::InactiveToggle))
            .expect("inactive toggle row");
        assert!(app.selected_session().is_none());

        app.new_companion_terminal();

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(app.status.text().contains("Select an agent first"));
        assert!(
            app.engine.companion_terminals.is_empty(),
            "no terminal should be spawned from a non-agent row",
        );
    }

    /// `new-terminal-for-project` opens the chooser with the `ProjectTerminal`
    /// intent even while an agent is selected; confirming a project spawns a
    /// PROJECT-owned terminal.
    #[test]
    fn new_terminal_for_project_opens_chooser_and_spawns_project_terminal() {
        let mut app = test_app(default_bindings());
        // An agent is selected (default fixture selects the session row's index).
        app.selected_left = 1;

        app.execute_command("new-terminal-for-project")
            .expect("open project chooser");

        match &app.prompt {
            PromptState::PickProject { intent, .. } => {
                assert_eq!(*intent, ProjectChooserIntent::ProjectTerminal);
            }
            other => panic!("expected PickProject prompt, got {other:?}"),
        }

        // Select the (only) project and confirm.
        if let PromptState::PickProject { list, .. } = &mut app.prompt {
            list.selected = 0;
        }
        app.confirm_project_chooser_selection()
            .expect("confirm spawns project terminal");

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let owner = app
            .engine
            .companion_terminals
            .values()
            .next()
            .map(|t| t.owner.clone())
            .expect("one terminal");
        assert!(
            matches!(owner, dux_core::model::TerminalOwner::Project(_)),
            "the spawned terminal must be project-owned, got {owner:?}",
        );
    }

    #[test]
    fn new_companion_terminal_spawns_when_session_selected() {
        let mut app = test_app(default_bindings());

        app.new_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.session_surface, SessionSurface::Terminal);
        assert_eq!(app.focus, FocusPane::Center);
    }

    /// TUI terminal spawn routes through the shared core creator, so every
    /// terminal gets a DISTINCT monotonic `sort_order` (not a hardcoded `1`,
    /// which would leave the default drag order at the mercy of `HashMap`
    /// iteration order) and the canonical "Terminal N" identity label.
    #[test]
    fn tui_terminal_spawn_stamps_distinct_sort_order_and_identity_label() {
        let mut app = test_app(default_bindings());

        app.new_companion_terminal();
        app.new_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 2);
        let mut orders: Vec<u64> = app
            .engine
            .companion_terminals
            .values()
            .map(|t| t.sort_order)
            .collect();
        orders.sort_unstable();
        assert_eq!(
            orders,
            vec![1, 2],
            "each spawned terminal must get a distinct, monotonic sort_order",
        );
        let mut labels: Vec<String> = app
            .engine
            .companion_terminals
            .values()
            .map(|t| t.label.clone())
            .collect();
        labels.sort();
        assert_eq!(
            labels,
            vec!["Terminal 1".to_string(), "Terminal 2".to_string()],
            "each terminal must carry the canonical Terminal N identity label",
        );
    }

    /// The journey: the user runs `new-standalone-agent` from the palette with
    /// nothing selected and no project in sight, and lands in the folder
    /// browser. The browser is the SAME one adding a project uses; what differs
    /// is that picking a folder here goes nowhere near the add-project
    /// validator, which rejects exactly the plain folder that is the ordinary
    /// case for a standalone agent.
    #[test]
    fn new_standalone_agent_command_opens_the_folder_browser_in_pick_a_folder_mode() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.engine.projects.clear();

        app.execute_command("new-standalone-agent")
            .expect("should open the name step");
        assert_in_the_standalone_name_step(&app, "palette");
        use_existing_folder(&mut app);

        match &app.prompt {
            PromptState::BrowseProjects { purpose, .. } => {
                assert_eq!(*purpose, crate::app::BrowsePurpose::StandaloneAgent);
            }
            other => panic!("expected the folder browser, got {other:?}"),
        }
    }

    /// From the name step, move to its button and press it: the folder browser
    /// for a folder the user already has.
    fn use_existing_folder(app: &mut App) {
        for _ in 0..2 {
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
                .expect("the focus key must be handled");
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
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

    /// The key opens the new-folder name step with its field focused, so a name
    /// typed straight after the key lands whole.
    #[test]
    fn a_name_typed_straight_after_the_standalone_key_lands_whole() {
        let mut app = test_app(default_bindings());
        app.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = false;
        app.focus = FocusPane::Left;

        for ch in "stui-chosen".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .expect("the key must be handled");
        }

        match &app.prompt {
            PromptState::NameStandaloneAgent { input, .. } => assert_eq!(input.text, "tui-chosen"),
            other => panic!("expected the standalone name step, got {other:?}"),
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

    /// Inside the project chooser, with the search idle, both keys fire:
    /// nothing is typing, so the letter is a command like every other row key.
    #[test]
    fn the_idle_project_chooser_starts_a_standalone_agent_on_either_key() {
        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app(default_bindings());
            app.execute_command("new-agent")
                .expect("the chooser must open");
            assert!(matches!(app.prompt, PromptState::PickProject { .. }));

            app.handle_key(key).expect("the key must be handled");

            assert_in_the_standalone_name_step(&app, &format!("{key:?}"));
        }
    }

    /// The same modal also asks which project to manage, which one a pull
    /// request is in, and which one to open a terminal in. "Start a standalone
    /// agent instead" answers none of those, so the key is inert and the
    /// chooser stays open.
    #[test]
    fn the_standalone_key_is_inert_in_the_choosers_other_intents() {
        for intent in [
            ProjectChooserIntent::Manage,
            ProjectChooserIntent::FromPrReference,
            ProjectChooserIntent::ProjectTerminal,
        ] {
            for key in [
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            ] {
                let mut app = test_app(default_bindings());
                app.open_project_chooser(intent);

                app.handle_key(key).expect("the key must be handled");

                match &app.prompt {
                    PromptState::PickProject {
                        intent: still_open, ..
                    } => assert_eq!(*still_open, intent, "{key:?}"),
                    other => {
                        panic!(
                            "{intent:?} with {key:?} must stay on its own question, got {other:?}"
                        )
                    }
                }
            }
        }
    }

    /// With the search engaged the letter belongs to the filter, and the chord
    /// is what still reaches dux. This is the whole reason the action carries
    /// two keys.
    #[test]
    fn the_searching_project_chooser_types_the_letter_and_fires_on_the_chord() {
        let mut app = test_app(default_bindings());
        app.execute_command("new-agent")
            .expect("the chooser must open");
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .expect("search engages");
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
            .expect("the letter types");

        match &app.prompt {
            PromptState::PickProject { list, .. } => {
                assert_eq!(
                    list.filter.text, "s",
                    "the letter must land in the filter, not start an agent"
                );
            }
            other => panic!("expected the chooser to still be open, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
            .expect("the chord must be handled");

        assert_in_the_standalone_name_step(&app, "searching chooser");
    }

    /// The new key must not have taken the chooser's own confirm with it: the
    /// highlighted project is still what Enter picks.
    #[test]
    fn the_project_chooser_confirm_key_still_picks_the_highlighted_project() {
        let mut app = test_app(default_bindings());
        app.execute_command("new-agent")
            .expect("the chooser must open");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert!(
            !matches!(app.prompt, PromptState::BrowseProjects { .. }),
            "confirming a project must never land in the standalone folder browser"
        );
        assert!(
            !matches!(app.prompt, PromptState::PickProject { .. }),
            "the chooser must have closed onto the project it picked"
        );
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

    /// Completion offers the folders the browser's own list shows, so a folder
    /// reached through a symbolic link can be completed as well as browsed to.
    #[test]
    fn path_completion_offers_a_symlinked_folder_the_browser_lists() {
        let root = tempfile::tempdir().expect("root");
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&target, &link).expect("symlink to a directory");
        let typed = format!("{}/", root.path().display());

        let candidates = App::path_editor_completion_candidates(&typed);

        assert!(
            candidates.contains(&format!("{}/", link.display())),
            "the symlinked folder must be offered like the real one, got {candidates:?}"
        );
        assert!(
            candidates.contains(&format!("{}/", target.display())),
            "the real folder beside it must still be offered, got {candidates:?}"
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

    /// The typed path reaches the same engine plan the navigated one does, so
    /// the shared refusals (an occupied folder here) answer both identically.
    #[test]
    fn a_typed_standalone_path_goes_through_the_shared_refusals() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(folder.path().to_string_lossy().to_string()),
        );

        app.open_standalone_agent_browser();
        type_path_and_confirm(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "the shared refusal must be reported: {}",
            app.status.text()
        );
        assert!(
            app.status.text().contains("already working in"),
            "the refusal must be the shared occupied-folder one, got: {}",
            app.status.text()
        );
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "a refused create must not have dispatched anything"
        );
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

    /// The title the open name prompt would create, or a panic naming what is
    /// open instead. Asks the same function the confirm key asks, so the two
    /// cannot answer differently.
    fn planned_standalone_title(app: &App) -> String {
        match app
            .planned_standalone_agent_create()
            .expect("the name prompt must be open")
            .expect("the plan must be accepted")
            .0
        {
            dux_core::worker::CreateAgentRequest::Standalone { title, .. } => title,
            other => panic!("expected a standalone create, got {other:?}"),
        }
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

    /// An empty field is the ordinary case: the agent is named after the
    /// folder, converted into a valid agent name, exactly as the web dialog's
    /// placeholder promises.
    #[test]
    fn an_empty_standalone_name_creates_the_agent_named_after_the_folder() {
        let mut app = test_app(default_bindings());
        let parent = tempfile::tempdir().expect("folder");
        let folder = parent.path().join("My Notes");
        std::fs::create_dir(&folder).expect("named folder");

        pick_standalone_folder(&mut app, &folder);
        assert_eq!(planned_standalone_title(&app), "My-Notes");

        // The name, then the provider question, left on the default.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
        assert_eq!(planned_standalone_title(&app), "My-Notes");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert!(
            matches!(app.prompt, PromptState::None),
            "confirming must close the prompt"
        );
        assert!(
            app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "confirming must have dispatched the create: {}",
            app.status.text()
        );
    }

    /// No branch is created here, but the field is the New agent prompt's: a
    /// space types a dash and a character a name cannot hold is refused. The
    /// one invalid name it lets through mid-typing, a trailing slash, keeps
    /// the prompt open with the refusal, as the New agent prompt does.
    #[test]
    fn a_typed_standalone_agent_name_follows_the_agent_name_rules() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");

        pick_standalone_folder(&mut app, folder.path());
        for ch in "notes for q3?/".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .expect("the letter must type into the field");
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
        assert!(
            matches!(app.prompt, PromptState::NameStandaloneAgent { .. }),
            "an invalid name keeps the prompt open"
        );
        assert_eq!(
            app.status.text(),
            dux_core::git::invalid_agent_name_refusal("notes-for-q3/").plain()
        );

        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .expect("the backspace must be handled");
        assert_eq!(planned_standalone_title(&app), "notes-for-q3");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");
        assert!(
            matches!(app.prompt, PromptState::ChangeAgentProvider(_)),
            "a valid name moves on to the provider question"
        );
    }

    /// The one-agent-per-folder refusal still runs on submit, and it is the
    /// engine's, shared with the web. The name step stays open on it with what
    /// was typed, so nothing the user entered is lost to the refusal.
    #[test]
    fn confirming_a_folder_that_already_hosts_an_agent_is_refused() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        let occupied = folder.path().to_string_lossy().to_string();
        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(occupied.clone()),
        );

        pick_standalone_folder(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("the confirm key must be handled");

        assert!(
            matches!(app.prompt, PromptState::NameStandaloneAgent { .. }),
            "the refusal must keep the name step open: {:?}",
            app.prompt
        );
        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "the refusal must be reported: {}",
            app.status.text()
        );
        assert!(
            app.status.text().contains("already working in"),
            "the refusal must be the shared occupied-folder one, got: {}",
            app.status.text()
        );
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "a refused create must not have dispatched anything"
        );
    }

    /// Escape abandons the creation the way the web dialog's Cancel does: no
    /// agent, nothing written into the folder, and the workspace back.
    #[test]
    fn escaping_the_standalone_name_prompt_creates_nothing() {
        let mut app = test_app(default_bindings());
        let folder = tempfile::tempdir().expect("folder");
        let before: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();

        pick_standalone_folder(&mut app, folder.path());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("the close key must be handled");

        assert!(
            matches!(app.prompt, PromptState::None),
            "escape must return to the workspace"
        );
        assert!(
            !app.engine.is_in_flight(&InFlightKey::CreateAgent),
            "escape must not create an agent"
        );
        let after: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(before, after, "escape must not touch the folder");
    }

    /// Every entry point ends in the same prompt: the palette command, both
    /// agents-pane keys and the project chooser's chord reach the folder
    /// browser, and picking there asks for a name.
    #[test]
    fn every_standalone_entry_point_ends_in_the_name_prompt() {
        let folder = tempfile::tempdir().expect("folder");
        let mut palette = test_app(default_bindings());
        palette
            .execute_command("new-standalone-agent")
            .expect("the palette command must open the browser");
        use_existing_folder(&mut palette);
        aim_and_pick(&mut palette, folder.path());
        assert!(
            matches!(palette.prompt, PromptState::NameStandaloneAgent { .. }),
            "the palette command must reach the name prompt"
        );

        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app(default_bindings());
            app.focus = FocusPane::Left;
            app.handle_key(key).expect("the key must be handled");
            use_existing_folder(&mut app);
            aim_and_pick(&mut app, folder.path());
            assert!(
                matches!(app.prompt, PromptState::NameStandaloneAgent { .. }),
                "{key:?} must reach the name prompt"
            );
        }

        // And the way out of the "New agent in project" chooser, for someone
        // who is already there and finds that no project fits. The chord is
        // the key that works there whether or not the search is engaged.
        let mut chooser = test_app(default_bindings());
        chooser
            .execute_command("new-agent")
            .expect("the chooser must open");
        chooser
            .handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
            .expect("the chord must be handled");
        use_existing_folder(&mut chooser);
        aim_and_pick(&mut chooser, folder.path());
        assert!(
            matches!(chooser.prompt, PromptState::NameStandaloneAgent { .. }),
            "the project chooser must reach the name prompt too"
        );
    }

    /// The journey: the user runs `new-standalone-terminal` from the palette with
    /// nothing selected and no project in sight. A terminal opens, owned by
    /// nothing, and it becomes the surface they are typing into.
    #[test]
    fn new_standalone_terminal_command_opens_a_terminal_owned_by_nothing() {
        let mut app = test_app(default_bindings());
        // Nothing selected, and the command still works: that is the whole point
        // of the kind (the agent and project commands both refuse here).
        app.engine.sessions.clear();
        app.engine.projects.clear();

        app.execute_command("new-standalone-terminal")
            .expect("should spawn a standalone terminal");

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let terminal = app.engine.companion_terminals.values().next().unwrap();
        assert_eq!(terminal.owner, dux_core::model::TerminalOwner::Standalone);
        assert!(app.active_terminal_id.is_some());
        assert_eq!(app.focus, FocusPane::Center);
        // The lifetime it promises has to be the one dux keeps: shutdown closes
        // every terminal, so a message saying nothing but the user closes it
        // would be wrong on the one event that always happens.
        assert!(
            app.status.text().contains("dux shuts down"),
            "the status must name every way the terminal ends; got {:?}",
            app.status.text()
        );
    }

    // The sidebar search over terminals is proved by a JOURNEY test rather than a
    // matcher call: see
    // `render::tests::the_sidebar_filter_hides_terminals_that_do_not_match_the_query`,
    // which opens the filter, types a query, and reads the surviving rows out of
    // the frame buffer, so it fails when the matcher is right but the list is
    // not filtered.

    #[test]
    fn mouse_click_discard_dialog_button_discards_changes() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        init_git_repo_with_modified_file(
            &app,
            "src/main.rs",
            "fn main() {}\n",
            "fn main() { println!(\"hi\"); }\n",
        );
        app.selected_left = 1;
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 1, 1)];
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "src/main.rs".to_string(),
            kind: dux_core::model::ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Confirm,
        };
        install_confirm_discard_overlay(&mut app);

        // Down+Up at the same coordinates fires the button action.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 53, 10));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 53, 10));

        assert!(matches!(app.prompt, PromptState::None));
        // The discard runs on a worker; its final replaces the busy.
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });
        let contents = std::fs::read_to_string(
            PathBuf::from(
                &app.engine.sessions[0]
                    .managed_worktree()
                    .expect("managed test session"),
            )
            .join("src/main.rs"),
        )
        .expect("discarded file");
        assert_eq!(contents, "fn main() {}\n");
    }

    #[test]
    fn mouse_click_delete_dialog_cancel_button_closes_prompt() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);
        install_confirm_delete_overlay(&mut app);

        // Down+Up at the same coordinates fires the Cancel button.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 35, 10));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 35, 10));

        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn mouse_click_delete_dialog_checkbox_toggles_delete_worktree() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);
        install_confirm_delete_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 7));

        match &app.prompt {
            PromptState::ConfirmDeleteAgent {
                offer: crate::app::DeleteBranchOffer::Pending,
                delete_branch: Some(false),
                delete_worktree,
                focus,
                ..
            } => {
                assert!(*delete_worktree);
                assert_eq!(*focus, DeleteAgentFocus::WorktreeCheckbox);
            }
            other => panic!("expected delete prompt, got {other:?}"),
        }
    }

    #[test]
    fn delete_agent_dialog_spaces_checkbox_from_buttons() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");

        let (checkbox, cancel_button) = match app.overlay_layout.active {
            OverlayMouseLayout::ConfirmDeleteAgent {
                branch_checkbox: None,
                other_branches_checkbox: None,
                checkbox: Some(checkbox),
                cancel_button,
                ..
            } => (checkbox.rect, cancel_button),
            other => panic!("expected delete-agent overlay layout, got {other:?}"),
        };
        let spacer_y = checkbox.y + checkbox.height;

        assert_eq!(
            cancel_button.y,
            spacer_y + 1,
            "buttons should start one blank row below the checkbox"
        );
        assert_eq!(
            terminal
                .backend()
                .buffer()
                .cell((cancel_button.x, spacer_y))
                .expect("spacer cell")
                .symbol(),
            " ",
            "expected blank space between checkbox and buttons"
        );
    }

    /// What git answers about an agent on `develop`, made by `origin`, that
    /// was also on each of `others` (all made by `others_origin`).
    fn branch_offer(
        origin: dux_core::branch_history::BranchOrigin,
        others: &[&str],
        others_origin: dux_core::branch_history::BranchOrigin,
    ) -> dux_core::branch_history::BranchOffer {
        let offered = |name: &str, origin| dux_core::branch_history::OfferedBranch {
            name: name.to_string(),
            oid: "a".repeat(40),
            origin,
        };
        let counted = Ok(dux_core::git::UnpushedCommits {
            count: 0,
            has_remote_refs: true,
        });
        dux_core::branch_history::BranchOffer {
            current_name: "develop".to_string(),
            current: Some(offered("develop", origin)),
            current_unpushed: counted.clone(),
            others: others
                .iter()
                .map(|name| offered(name, others_origin))
                .collect(),
            others_unpushed: counted,
            both_unpushed: Ok(dux_core::git::UnpushedCommits {
                count: 0,
                has_remote_refs: true,
            }),
            newly_seen: Vec::new(),
            uncommitted_files: Ok(0),
            protected: Vec::new(),
        }
    }

    /// A delete-agent prompt on a managed agent in a chosen state.
    fn delete_agent_prompt_state(
        app: &App,
        offer: crate::app::DeleteBranchOffer,
        worktree: dux_core::engine::WorktreeOnDelete,
    ) -> PromptState {
        PromptState::ConfirmDeleteAgent {
            offer,
            attached: Vec::new(),
            session_id: app.engine.sessions[0].id.clone(),
            agent_label: "agent".to_string(),
            target: crate::app::DeleteAgentTarget::Managed {
                branch_name: "develop".to_string(),
                worktree_shared: false,
            },
            focus: DeleteAgentFocus::Cancel,
            delete_worktree: worktree == dux_core::engine::WorktreeOnDelete::Remove,
            delete_branch: None,
            delete_other_branches: None,
        }
    }

    fn delete_agent_focus(app: &App) -> DeleteAgentFocus {
        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => *focus,
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    fn tab_through(app: &mut App, expected: &[DeleteAgentFocus], why: &str) {
        for expected in expected {
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
                .unwrap();
            assert_eq!(delete_agent_focus(app), *expected, "{why}");
        }
    }

    /// A box whose loss git could not count cannot be answered: it is no focus
    /// stop, a click does not tick it, and even a branch dux made goes as a
    /// failed check, so it is kept. The other box still answers.
    #[test]
    fn a_box_git_could_not_count_is_skipped_and_its_branch_kept() {
        use DeleteAgentFocus::{Cancel, Delete, OtherBranchesCheckbox, WorktreeCheckbox};
        use dux_core::branch_history::{BranchOrigin, Unchecked};
        use dux_core::engine::WorktreeOnDelete::Remove;
        let mut offer = branch_offer(BranchOrigin::Dux, &["spike"], BranchOrigin::Dux);
        offer.current_unpushed = Err("git rev-list failed".to_string());
        let mut app = test_app(default_bindings());
        app.prompt =
            delete_agent_prompt_state(&app, crate::app::DeleteBranchOffer::answered(offer), Remove);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, OtherBranchesCheckbox, Cancel],
            "the uncounted first box is no stop",
        );
        app.toggle_delete_agent_branch_box(OverlayCheckboxId::DeleteAgentBranch);
        let PromptState::ConfirmDeleteAgent {
            target,
            offer,
            delete_branch,
            delete_other_branches,
            ..
        } = &app.prompt
        else {
            panic!("expected the delete-agent confirmation");
        };
        assert_eq!(*delete_branch, None, "a click must not tick it");
        assert!(!offer.current_ticked(*delete_branch));
        let answers = target
            .branch_answers(Remove, offer, *delete_branch, *delete_other_branches)
            .expect("the boxes were on screen");
        let current = answers.current.expect("the first box answers");
        assert_eq!(current.unchecked, Some(Unchecked::Failed));
        assert!(!current.delete && current.branches.is_empty());
        let others = answers.others.expect("the second box answers");
        assert!(others.delete, "the counted box keeps its default");
        assert_eq!(others.branches.len(), 1);
    }

    /// A branch box is a focus stop only while it is painted and enabled, so
    /// the ring asks the same questions the renderer does: the worktree is
    /// going, git has answered, and (for the second box) the agent was on
    /// another branch.
    #[test]
    fn the_branch_boxes_are_focus_stops_only_while_they_are_offered() {
        use DeleteAgentFocus::{
            BranchCheckbox, Cancel, Delete, OtherBranchesCheckbox, WorktreeCheckbox,
        };
        use dux_core::branch_history::BranchOrigin;
        use dux_core::engine::WorktreeOnDelete::{Keep, Remove};
        let ready = |others: &[&str]| {
            crate::app::DeleteBranchOffer::answered(branch_offer(
                BranchOrigin::Dux,
                others,
                BranchOrigin::After,
            ))
        };
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_state(&app, ready(&["a"]), Keep);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, Cancel],
            "the worktree stays",
        );

        app.prompt =
            delete_agent_prompt_state(&app, crate::app::DeleteBranchOffer::Pending, Remove);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, Cancel],
            "git has not answered",
        );

        app.prompt = delete_agent_prompt_state(&app, ready(&[]), Remove);
        tab_through(
            &mut app,
            &[Delete, WorktreeCheckbox, BranchCheckbox, Cancel],
            "no other branch, no second box",
        );

        app.prompt = delete_agent_prompt_state(&app, ready(&["a"]), Remove);
        tab_through(
            &mut app,
            &[
                Delete,
                WorktreeCheckbox,
                BranchCheckbox,
                OtherBranchesCheckbox,
                Cancel,
            ],
            "both boxes",
        );
    }

    /// Space acts on the focused control, and a box starts in its default:
    /// the second box over a branch dux cannot vouch for starts unticked.
    #[test]
    fn space_toggles_the_focused_branch_box_from_its_default() {
        use dux_core::branch_history::BranchOrigin;
        let mut app = test_app(default_bindings());
        let offer = crate::app::DeleteBranchOffer::answered(branch_offer(
            BranchOrigin::Dux,
            &["visited"],
            BranchOrigin::After,
        ));
        app.prompt =
            delete_agent_prompt_state(&app, offer, dux_core::engine::WorktreeOnDelete::Remove);
        if let PromptState::ConfirmDeleteAgent { focus, .. } = &mut app.prompt {
            *focus = DeleteAgentFocus::OtherBranchesCheckbox;
        }
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();
        match &app.prompt {
            PromptState::ConfirmDeleteAgent {
                delete_branch,
                delete_other_branches,
                ..
            } => {
                assert_eq!(*delete_other_branches, Some(true), "ticked from unticked");
                assert_eq!(*delete_branch, None, "the first box is untouched");
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    /// What the dialog sends: each ticked box pins exactly the branches it
    /// named, an unticked one pins nothing, and a dialog git has not answered
    /// yet says so for both boxes rather than falling back to a default.
    #[test]
    fn the_delete_dialog_sends_pinned_answers_and_fails_closed() {
        use dux_core::branch_history::{BoxWire, BranchOrigin, Unchecked};
        let target = crate::app::DeleteAgentTarget::Managed {
            branch_name: "develop".to_string(),
            worktree_shared: false,
        };
        let remove = dux_core::engine::WorktreeOnDelete::Remove;
        let offer = crate::app::DeleteBranchOffer::answered(branch_offer(
            BranchOrigin::Dux,
            &["visited"],
            BranchOrigin::After,
        ));
        let answers = target.branch_answers(remove, &offer, None, None).unwrap();
        let current = answers.current.unwrap();
        assert!(current.delete);
        assert_eq!(current.branches[0].name, "develop");
        assert_eq!(
            answers.others.unwrap(),
            BoxWire {
                delete: false,
                branches: Vec::new(),
                unchecked: None,
                offered: vec!["visited".to_string()],
            },
            "dux cannot vouch for a branch made after the agent"
        );
        let answers = target
            .branch_answers(remove, &offer, None, Some(true))
            .unwrap();
        assert_eq!(answers.others.unwrap().branches[0].name, "visited");

        let pending = target
            .branch_answers(
                remove,
                &crate::app::DeleteBranchOffer::Pending,
                Some(true),
                None,
            )
            .unwrap();
        for answer in [pending.current.unwrap(), pending.others.unwrap()] {
            assert_eq!(answer.unchecked, Some(Unchecked::Pending));
            assert_eq!(answer.branches, Vec::new());
        }
        assert_eq!(
            target.branch_answers(dux_core::engine::WorktreeOnDelete::Keep, &offer, None, None),
            None,
            "with the worktree kept no box was on screen, so nothing was asked"
        );

        // A box the dialog does not show says so, the same value the web
        // sends: nothing it would have covered is deleted.
        let not_offered = BoxWire {
            unchecked: Some(Unchecked::NotOffered),
            ..BoxWire::default()
        };
        let lone = crate::app::DeleteBranchOffer::answered(branch_offer(
            BranchOrigin::Dux,
            &[],
            BranchOrigin::After,
        ));
        let answers = target.branch_answers(remove, &lone, None, None).unwrap();
        assert_eq!(answers.others, Some(not_offered.clone()));
        let mut own = branch_offer(BranchOrigin::Dux, &["visited"], BranchOrigin::After);
        own.current = None;
        own.protected = vec!["develop".to_string()];
        let answers = target
            .branch_answers(
                remove,
                &crate::app::DeleteBranchOffer::answered(own),
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            answers.current,
            Some(not_offered),
            "the project's own branch is offered in no box, not a failed check"
        );
    }

    #[test]
    fn shift_tab_moves_delete_agent_focus_backwards() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::WorktreeCheckbox,
                    "Shift-Tab should move backward from Cancel to the checkbox"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::Delete,
                    "Shift-Tab should continue backward from the checkbox to Delete"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    #[test]
    fn tab_with_shift_moves_delete_agent_focus_backwards() {
        let mut app = test_app(default_bindings());
        app.prompt = delete_agent_prompt_for_fixture_session(&app);

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::WorktreeCheckbox,
                    "Shift-Tab delivered as Tab + Shift should move backward to the checkbox"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => {
                assert_eq!(
                    *focus,
                    DeleteAgentFocus::Delete,
                    "Tab + Shift should continue backward from the checkbox to Delete"
                );
            }
            other => panic!("expected delete-agent confirmation, got {other:?}"),
        }
    }

    #[test]
    fn tab_with_shift_moves_non_default_branch_focus_backwards_when_checkbox_present() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmNonDefaultBranch {
            add: crate::app::PendingProjectAdd {
                path: "/tmp/project".to_string(),
                name: "project".to_string(),
            },
            current_branch: "feature".to_string(),
            kind: BranchWarningKind::Known {
                default_branch: "main".to_string(),
            },
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: true,
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Checkbox,
                    "Tab + Shift should move backward from Cancel to the checkbox"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Add,
                    "Tab + Shift should continue backward from the checkbox to Add"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }
    }

    #[test]
    fn tab_with_shift_moves_non_default_branch_focus_backwards_without_checkbox() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmNonDefaultBranch {
            add: crate::app::PendingProjectAdd {
                path: "/tmp/project".to_string(),
                name: "project".to_string(),
            },
            current_branch: "feature".to_string(),
            kind: BranchWarningKind::Heuristic,
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: false,
        };

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Add,
                    "Tab + Shift should reverse-toggle between the two buttons when no checkbox exists"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT))
            .unwrap();

        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => {
                assert_eq!(
                    *focus,
                    ConfirmNonDefaultBranchFocus::Cancel,
                    "A second Tab + Shift should cycle back to Cancel"
                );
            }
            other => panic!("expected non-default-branch confirmation, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_rename_input_moves_cursor() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.prompt = PromptState::RenameSession {
            session_id: sid,
            input: TextInput::with_text("rename me".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        install_rename_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 29, 10));

        // The synthetic rect starts at column 24 and the field renders one
        // leading space, so column 29 sits on text character 4.
        match &app.prompt {
            PromptState::RenameSession { input, .. } => assert_eq!(input.cursor, 4),
            _ => panic!("expected rename prompt"),
        }
    }

    #[test]
    fn mouse_click_rename_checkbox_toggles_branch_rename() {
        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.prompt = PromptState::RenameSession {
            session_id: sid,
            input: TextInput::with_text("rename me".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        install_rename_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 12));

        match &app.prompt {
            PromptState::RenameSession { rename_branch, .. } => assert!(*rename_branch),
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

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

    /// The "open in the OS" actions resolve their path from the picker's own
    /// selection, not from the fullscreen VIEWER: with the picker open and a run
    /// highlighted they must not report "No startup command log is selected."
    #[test]
    fn the_open_actions_resolve_the_pickers_own_selection() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::StartupCommandLogs(startup_command_logs_prompt());
        assert!(
            app.startup_log_viewer.is_none(),
            "the picker is the only surface open, which is the bug's setup"
        );

        app.select_startup_command_log(1);

        assert_eq!(
            app.selected_startup_command_log_path(),
            Some(PathBuf::from("/tmp/install.log")),
            "the picker's highlighted run is what the open actions act on"
        );
        assert_eq!(
            app.selected_startup_command_log_path()
                .as_deref()
                .and_then(std::path::Path::parent),
            Some(std::path::Path::new("/tmp")),
            "and the folder action reaches its directory"
        );
    }

    /// The viewer keeps answering when it is the surface that is open, so the
    /// fix adds the picker rather than swapping one surface for the other.
    #[test]
    fn the_open_actions_still_resolve_the_viewers_path_when_no_picker_is_open() {
        let mut app = test_app(default_bindings());
        app.startup_log_viewer = Some(StartupLogViewer {
            scope_label: "project \"demo\"".to_string(),
            path: Some(PathBuf::from("/tmp/viewer.log")),
            display_name: "viewer.log".to_string(),
            content: String::new(),
            scroll_offset: 0,
            wrap_width: 0,
            wrapped: Vec::new(),
            search: TextInput::new(),
            searching: false,
            return_to: None,
        });

        assert_eq!(
            app.selected_startup_command_log_path(),
            Some(PathBuf::from("/tmp/viewer.log"))
        );
    }

    /// The fullscreen viewer is kept, promoted from the picker for full-screen
    /// reading of whichever run is selected.
    #[test]
    fn the_picker_promotes_the_selected_run_to_the_fullscreen_viewer() {
        let mut app = test_app(default_bindings());
        let (older, _) = seed_two_startup_runs(&app);
        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "startup command logs picker to open", |app| {
            matches!(app.prompt, PromptState::StartupCommandLogs(_))
        });
        tap(&mut app, KeyCode::Down);
        drain_until(&mut app, "older startup log preview", |app| {
            startup_logs_prompt(app).content == "old log"
        });

        tap(&mut app, KeyCode::Enter);

        assert!(
            matches!(app.prompt, PromptState::None),
            "promoting closes the picker"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::StartupLog);
        let viewer = app.startup_log_viewer.as_ref().expect("log viewer");
        assert_eq!(viewer.display_name, older);
        assert_eq!(
            viewer.content, "old log",
            "the viewer shows the run the picker had selected, not the newest"
        );
    }

    /// An empty scope opens nothing. It reports through the same keyed status
    /// API every other outcome of this load reports through.
    #[test]
    fn a_scope_with_no_runs_reports_instead_of_opening_an_empty_picker() {
        let mut app = test_app(default_bindings());

        app.open_startup_command_logs().expect("open logs");
        drain_until(&mut app, "empty startup command logs status", |app| {
            app.status.message().contains("No startup command")
        });

        assert!(
            matches!(app.prompt, PromptState::None),
            "an empty picker is not a useful surface"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert!(
            app.status.message().contains("No startup command"),
            "the empty case is reported, not silent: {:?}",
            app.status.message()
        );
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
    fn mouse_click_name_prompt_checkbox_toggles_randomized_name() {
        let mut app = test_app(default_bindings());
        let project = app.selected_project().cloned().expect("selected project");
        app.begin_new_agent_for_project(project);
        complete_create_agent_branch_inspection(&mut app, "main", "main");
        install_name_new_agent_overlay(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 30, 12));

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                randomize_name,
                randomized_name,
                focus,
                ..
            } => {
                assert!(*randomize_name);
                assert_eq!(*focus, NameNewAgentFocus::RandomizedNameCheckbox);
                assert_ne!(input.text, "");
                assert_eq!(randomized_name.as_deref(), Some(input.text.as_str()));
            }
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_while_prompt_open_does_not_change_underlying_focus() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Left;
        app.prompt = PromptState::Command {
            input: TextInput::with_text("help".to_string()),
            selected: 0,
        };
        install_command_overlay(&mut app, 1);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));

        assert_eq!(app.focus, FocusPane::Left);
        assert!(matches!(app.prompt, PromptState::Command { .. }));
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

    #[test]
    fn focus_skips_removed_git_pane_forward() {
        let mut app = test_app(default_bindings());
        app.panes.right_hidden = true;
        app.focus = FocusPane::Center;

        // Tab from Center should skip Files and go to Left
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.focus, FocusPane::Left);
    }

    #[test]
    fn resume_fallback_retries_with_fresh_session_on_quick_exit() {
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
        // Spawn a process that exits immediately without producing output.
        let args = vec!["-c".to_string(), "exit 1".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn quick-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.engine
            .resume_fallback_candidates
            .insert(TabId::new(slot_tab.clone()), std::time::Instant::now());
        // The resumed launch was started here, so its fallback is this surface's.
        app.tui_fallback_tabs.insert(slot_tab.clone());
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        // Wait for the process to exit.
        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "resume fallback relaunch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.status.text().contains("No prior session to resume")
        });

        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should still be present after fallback retry"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
        // The engine-initiated fallback relaunch is never
        // fullscreen-seeking, so it lands focused-but-minimized.
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
        assert_eq!(app.focus, FocusPane::Center);
        assert!(
            !app.engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(&slot_tab)),
            "candidate should have been removed after fallback"
        );
        assert!(
            app.status.text().contains("No prior session to resume"),
            "status should inform user about fallback: {:?}",
            app.status.text()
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
    fn no_fallback_for_non_candidate_sessions() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // Spawn a process that exits immediately, but do NOT add it as a candidate.
        let args = vec!["-c".to_string(), "exit 1".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn quick-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        // Deliberately not adding to resume_fallback_candidates.
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "provider to exit and clear", |app| {
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
        });

        // Without being a candidate, the session should just go to detached.
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should have been removed"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Detached);
    }

    #[test]
    fn zero_exit_clears_desired_running() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "exit 0".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn zero-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_desired_running(&session_id, dux_core::model::DesiredRunning::Running);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "provider to exit and clear", |app| {
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
        });

        assert!(!app.engine.sessions[0].desired_running);
        let loaded = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert!(!loaded[0].desired_running);
    }

    #[test]
    fn nonzero_exit_keeps_desired_running() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "exit 1".to_string()];
        let client = PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
            .expect("spawn nonzero-exit");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_desired_running(&session_id, dux_core::model::DesiredRunning::Running);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "provider to exit and clear", |app| {
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
        });

        assert!(app.engine.sessions[0].desired_running);
        let loaded = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert!(loaded[0].desired_running);
    }

    #[test]
    fn quick_nonzero_exit_reports_minimal_output() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec![
            "-c".to_string(),
            "echo 'custom provider failed'; exit 1".to_string(),
        ];
        let client = PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000)
            .expect("spawn nonzero-output");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_desired_running(&session_id, dux_core::model::DesiredRunning::Running);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        std::thread::sleep(std::time::Duration::from_millis(200));
        drain_until(&mut app, "quick nonzero exit error status", |app| {
            app.status.text().contains("custom provider failed")
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("custom provider failed"),
            "status should include provider output, got: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn startup_auto_reopens_eligible_sessions() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                args: Vec::new(),
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                ..Default::default()
            },
        );
        app.engine.config.ui.auto_reopen_agents = true;
        app.engine.sessions[0].desired_running = true;

        app.restore_sessions();
        drain_until(&mut app, "startup auto-reopen agent launch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.engine.sessions[0].status == SessionStatus::Active
        });

        assert!(app.engine.providers.contains_key(TabIdRef::new(&slot_tab)));
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
    }

    #[test]
    fn startup_auto_reopen_respects_global_project_and_agent_opt_outs() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "codex".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                ..Default::default()
            },
        );
        app.engine.sessions[0].desired_running = true;

        app.engine.config.ui.auto_reopen_agents = false;
        app.restore_sessions();
        assert!(app.engine.providers.is_empty());

        app.engine.config.ui.auto_reopen_agents = true;
        app.engine.projects[0].auto_reopen_agents = Some(false);
        app.restore_sessions();
        assert!(app.engine.providers.is_empty());

        app.engine.projects[0].auto_reopen_agents = None;
        app.engine.sessions[0].auto_reopen_enabled = false;
        app.restore_sessions();
        assert!(app.engine.providers.is_empty());
    }

    #[test]
    fn hung_resume_falls_back_to_fresh_session_once() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "opencode".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), "sleep 5".to_string()],
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                resume_wait_timeout_ms: Some(10),
                ..Default::default()
            },
        );
        app.engine.sessions[0].provider = ProviderKind::from_str("opencode");
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn hung resume");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);
        app.engine.resume_fallback_candidates.insert(
            TabId::new(slot_tab.clone()),
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(20))
                .expect("the monotonic clock reads past the offset a test steps back"),
        );
        app.selected_left = 1;
        app.session_surface = SessionSurface::Agent;

        drain_until(&mut app, "hung resume timeout fallback relaunch", |app| {
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab))
                && !app
                    .engine
                    .is_in_flight(&InFlightKey::AgentLaunch(TabId::new(slot_tab.clone())))
                && app.status.text().contains("Resume timed out")
        });

        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "provider should still be present after timeout fallback"
        );
        assert_eq!(app.engine.sessions[0].status, SessionStatus::Active);
        assert!(
            !app.engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new(&slot_tab)),
            "candidate should have been removed after timeout fallback"
        );
        assert!(
            app.status.text().contains("Resume timed out"),
            "status should inform user about timeout fallback: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn hung_fresh_session_does_not_retry_forever() {
        let mut app = test_app(default_bindings());
        app.engine.config.providers.commands.insert(
            "opencode".to_string(),
            crate::config::ProviderCommandConfig {
                command: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), "sleep 5".to_string()],
                resume_args: Some(vec!["-c".to_string(), "sleep 5".to_string()]),
                resume_wait_timeout_ms: Some(10),
                ..Default::default()
            },
        );
        app.engine.sessions[0].provider = ProviderKind::from_str("opencode");
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        let client =
            PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn fresh hang");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.engine
            .mark_session_status(&session_id, SessionStatus::Active);

        app.drain_events();
        std::thread::sleep(std::time::Duration::from_millis(30));
        app.drain_events();

        assert!(app.engine.providers.contains_key(TabIdRef::new(&slot_tab)));
        assert!(app.engine.resume_fallback_candidates.is_empty());
    }

    // ── Scroll-mode input suppression tests ─────────────────────────

    /// The jump-to-top half. `set_pty_scrollback_max` is a third, separate call
    /// site, and it is the one a user reaches for to read the start of a long
    /// build log.
    #[test]
    fn a_real_jump_to_top_key_enters_scroll_mode() {
        let mut app = app_with_history_at_the_live_edge();
        app.input_target = InputTarget::None;
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;

        let combo = app
            .bindings
            .first_key_reaching(Action::ScrollToTop, |_| true)
            .expect("ScrollToTop has a binding");
        app.handle_center_key(press(combo)).expect("center key");

        assert!(
            app.selected_terminal_surface_client()
                .unwrap()
                .scrollback_offset()
                > 0,
            "the key must have moved the view (otherwise this proves nothing)"
        );
        assert!(
            app.scroll_mode_active(),
            "jumping to the top of the scrollback must ENTER scroll mode"
        );
    }

    #[test]
    fn scrolled_back_allows_exit_interactive() {
        let mut app = app_with_scrolled_back_pty();
        assert_eq!(app.input_target, InputTarget::Agent);

        // Feed Ctrl-g (0x07): the fullscreen toggle should still work.
        let result = app.process_raw_input_bytes(&[0x07]);
        assert!(!result);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "the fullscreen toggle must work even when scrolled back"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);

        // The same toggle sent as a Kitty key, by a host sending extended keys.
        let mut app = app_with_scrolled_back_pty();
        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        app.process_raw_input_bytes(b"\x1b[103;5u");
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
    }

    #[test]
    fn typing_into_agent_records_input_for_indicator_suppression() {
        let (mut app, slot_tab) = app_with_live_agent_pty();
        assert!(!app.engine.pty_input.contains_key(&slot_tab));

        app.process_raw_input_bytes(b"x");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "typing into the focused agent must record input so the echo isn't \
             mistaken for the agent working"
        );
    }

    /// A batch that ends in an intercepted action which LEAVES the function
    /// early still has to stamp the bytes it flushed on the way out. The
    /// `ToggleFullscreen` arm flushes the pending forward batch to the PTY and then
    /// returns before the tail, so without an explicit stamp those keystrokes
    /// reached the child and recorded nothing, and their echo read as the agent
    /// working. `ToggleFullscreen`'s default binding is Ctrl-g (0x07).
    #[test]
    fn input_flushed_on_the_exit_interactive_path_still_records_pty_input() {
        let (mut app, slot_tab) = app_with_live_agent_pty();

        app.process_raw_input_bytes(b"x\x07");

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "bytes flushed to the PTY on an early-return path must still record input"
        );
    }

    #[test]
    fn pending_bytes_seeded_through_the_compatibility_buffer_complete_one_sequence() {
        let (mut app, slot_tab) = app_with_live_agent_pty();
        app.raw_input_buf = b"\x1b[".to_vec();

        app.process_raw_input_bytes(b"A");

        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "the completed arrow sequence must reach the focused PTY"
        );
    }

    #[test]
    fn macro_bar_interception_flushes_and_stamps_earlier_bytes() {
        let (mut app, slot_tab) = app_with_live_agent_pty();
        app.engine.config.macros.entries.insert(
            "test".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.process_raw_input_bytes(b"x\x1c");

        assert!(
            app.macro_bar.is_some(),
            "the intercept must open the macro bar"
        );
        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "bytes before the intercept must be flushed and stamped first"
        );
    }

    #[test]
    fn scrolled_back_typing_clears_selection_without_stamping_input() {
        let mut app = test_app(default_bindings());
        fill_and_select_l30(&mut app);
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        enter_scroll_mode(&mut app, 3);
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        assert!(
            app.terminal_selection.is_some(),
            "the fixture must start selected"
        );

        app.process_raw_input_bytes(b"x");

        assert!(
            app.terminal_selection.is_none(),
            "a typed key retires the selection even when scroll mode drops it"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a dropped key must not stamp PTY input"
        );
    }

    #[test]
    fn arrow_key_passthrough_records_input_when_not_scrolled_back() {
        // Arrow keys are bound to line-scroll but pass through to the PTY when
        // not scrolled back. They echo back like typing, so they must also
        // record input.
        let (mut app, slot_tab) = app_with_live_agent_pty();

        app.process_raw_input_bytes(b"\x1b[A");
        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "arrow-key passthrough reaches the agent PTY and must record input"
        );
    }

    #[test]
    fn scrolled_back_input_does_not_record_pty_input() {
        // When scrolled back, keystrokes are suppressed and never reach the
        // PTY, so there is no echo to discount, so nothing should be recorded.
        let mut app = app_with_scrolled_back_pty();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.process_raw_input_bytes(b"x");
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "input suppressed by scrollback must not record a stamp"
        );
    }

    #[test]
    fn typing_into_companion_terminal_records_input_under_the_terminal_id() {
        // A terminal keystroke stamps pty_input under the TERMINAL id so the
        // terminal's own echo isn't mistaken for the terminal working. It must
        // stamp the terminal id, never the owning agent's id (terminal output
        // never feeds the agent's working state).
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let args = vec!["-c".to_string(), "sleep 5".to_string()];
        app.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::app::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session(session_id.clone()),
                label: "shell".to_string(),
                foreground_cmd: None,
                client: PtyClient::spawn("sh", &args, std::path::Path::new("."), 24, 80, 100)
                    .expect("spawn terminal"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        app.active_terminal_id = Some("term-1".to_string());
        app.session_surface = SessionSurface::Terminal;
        app.input_target = InputTarget::Terminal;

        app.process_raw_input_bytes(b"x");
        assert!(
            app.engine.pty_input.contains_key("term-1"),
            "typing into a companion terminal must record input under the terminal id"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a terminal keystroke must never stamp the owning agent's id"
        );
    }

    /// A forwarded wheel is not a keystroke: stamping the window typing does
    /// would make scrolling an alt-screen agent read as Typing. It stamps the
    /// POINTER window instead, which suppresses the repaint it provokes without
    /// ever claiming the user typed.
    #[test]
    fn a_forwarded_wheel_stamps_the_pointer_window_not_the_typing_one() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        fill_and_select_l30(&mut app);
        set_forward_scroll(&mut app, ForwardScroll::Always);
        app.input_target = InputTarget::Agent;
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.process_raw_input_bytes(WHEEL_UP_IN_PANE);

        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "scrolling is not typing, so a forwarded wheel must not stamp the \
             typing window"
        );
        assert!(
            app.engine.recent_pointer_input(&slot_tab),
            "it must stamp the pointer window, so the child's repaint is not \
             read as the agent working"
        );
    }

    /// The non-interactive wheel path forwards the same SGR report through a
    /// different function, so it needs the same stamp.
    #[test]
    fn a_wheel_forwarded_outside_interactive_mode_stamps_the_pointer_window() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        fill_and_select_l30(&mut app);
        set_forward_scroll(&mut app, ForwardScroll::Always);
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        app.handle_center_mouse_wheel(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 30,
            row: 5,
            modifiers: crossterm::event::KeyModifiers::NONE,
        });

        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a wheel is never typing, on any path"
        );
        assert!(
            app.engine.recent_pointer_input(&slot_tab),
            "the non-interactive wheel path must stamp the pointer window too"
        );
    }

    #[test]
    fn typing_still_stamps_only_the_typing_window() {
        let (mut app, slot_tab) = app_with_live_agent_pty();

        app.process_raw_input_bytes(b"x");

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "a real keystroke still records input for echo suppression"
        );
        assert!(
            !app.engine.recent_pointer_input(&slot_tab),
            "and it must not stamp the pointer window"
        );
    }

    // ── Minimized typing (typeable center pane) ─────────────────────

    /// With extended keys on, Shift-Enter reaches the windowed child as the
    /// soft newline and every other key as its classic bytes, whether or not
    /// the child pushed Kitty flags: dux's emulator never offers them.
    #[test]
    fn the_windowed_pane_sends_classic_keys_with_shift_enter_as_a_soft_newline() {
        for prelude in ["", "\\033[>1u"] {
            let mut app = app_with_minimized_typeable_caret_child(prelude);
            app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
            press_through_the_terminal(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
            press_through_the_terminal(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            press_through_the_terminal(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
            press_through_the_terminal(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
            press_through_the_terminal(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
            press_through_the_terminal(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            press_through_the_terminal(&mut app, KeyCode::Char('['), KeyModifiers::CONTROL);
            // Neither chord is bound, so each falls through to the child in
            // its classic form.
            press_through_the_terminal(
                &mut app,
                KeyCode::Enter,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            );
            press_through_the_terminal(
                &mut app,
                KeyCode::Enter,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            );
            // A Super chord has no classic form, so it types nothing.
            press_through_the_terminal(&mut app, KeyCode::Char('x'), KeyModifiers::SUPER);
            press_through_the_terminal(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
            // `cat -v` passes a line feed through, so Shift-Enter and Ctrl-j
            // each start a new row, while Enter's CR shows as `^M`.
            wait_for_grid_rows(&mut app, "READY\n^M\n^Ca^[^[^M^[^Mz");
        }
    }

    /// With extended keys off, the windowed pane sends classic bytes:
    /// Shift-Enter is a CR and Super-x types its letter.
    #[test]
    fn with_extended_keys_off_the_windowed_pane_sends_classic_bytes() {
        let mut app = app_with_minimized_typeable_caret_child("");
        press_through_the_terminal(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
        press_through_the_terminal(&mut app, KeyCode::Char('x'), KeyModifiers::SUPER);
        wait_for_grid_row(&mut app, "READY^Mx");

        // A run started from a config holding `off` reads keys the classic
        // way, and a reload to `auto` changes nothing until the next start.
        let mut started = app_with_minimized_typeable_caret_child("");
        started.engine.config.ui.extended_keys = "off".to_string();
        assert_eq!(
            started.begin_extended_keys(),
            dux_core::config::ExtendedKeysMode::Off
        );
        assert_eq!(started.extended_keys, crate::keybindings::ExtendedKeys::Off);
        let mut reloaded = started.engine.config.clone();
        reloaded.ui.extended_keys = "auto".to_string();
        started.apply_reloaded_config(reloaded);
        assert_eq!(started.extended_keys, crate::keybindings::ExtendedKeys::Off);
        assert_eq!(
            started.host_keys.mode,
            dux_core::config::ExtendedKeysMode::Off
        );
        press_through_the_terminal(&mut started, KeyCode::Enter, KeyModifiers::SHIFT);
        wait_for_grid_row(&mut started, "READY^M");
    }

    /// A child that enabled application cursor keys (DECSET 1) receives an
    /// unmodified arrow as SS3 (`ESC O A`), while a MODIFIED arrow keeps the
    /// CSI 1;m form even in application mode, exactly as xterm sends them.
    #[test]
    fn windowed_arrow_honors_the_childs_app_cursor_mode() {
        let mut app = app_with_minimized_typeable_caret_child("\\033[?1h");
        let mut app_cursor = false;
        for _ in 0..200 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_app_cursor)
            {
                app_cursor = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app_cursor, "test setup: the child must have DECCKM on");

        tap_center(&mut app, KeyCode::Up, KeyModifiers::NONE);
        wait_for_grid_row(&mut app, "READY^[OA");

        // A MODIFIED arrow (one that is not a dux chord: Ctrl-arrows switch
        // tabs and never reach the agent) keeps the CSI 1;m form.
        tap_center(&mut app, KeyCode::Up, KeyModifiers::SHIFT);
        wait_for_grid_row(&mut app, "READY^[OA^[[1;2A");
    }

    /// After the child turns application cursor keys back off (DECRST 1),
    /// an unmodified arrow returns to the CSI form.
    #[test]
    fn windowed_arrow_returns_to_csi_after_the_child_resets_deccm() {
        let mut app = app_with_minimized_typeable_caret_child("\\033[?1h\\033[?1l");
        assert!(
            app.selected_terminal_surface_client()
                .is_some_and(|p| !p.has_app_cursor()),
            "test setup: DECRST 1 must have turned application cursor keys off"
        );

        tap_center(&mut app, KeyCode::Up, KeyModifiers::NONE);
        wait_for_grid_row(&mut app, "READY^[[A");
    }

    /// Typed characters (capitals included) and Enter reach the PTY writer:
    /// the canonical-mode child only sees the line once the forwarded CR
    /// flushes it, so the echoed row proves every byte arrived.
    #[test]
    fn typing_reaches_the_minimized_agent_pty() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('H'), KeyModifiers::SHIFT);
        tap_center(&mut app, KeyCode::Char('i'), KeyModifiers::NONE);
        tap_center(&mut app, KeyCode::Enter, KeyModifiers::NONE);

        wait_for_grid_row(&mut app, "Hi");
    }

    /// Ctrl-j is the soft-newline key: it must encode as LF and flush the
    /// canonical line exactly as Enter's CR does.
    #[test]
    fn ctrl_j_reaches_the_minimized_agent_pty_as_a_line_feed() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('o'), KeyModifiers::NONE);
        tap_center(&mut app, KeyCode::Char('k'), KeyModifiers::NONE);
        tap_center(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);

        wait_for_grid_row(&mut app, "ok");
    }

    /// The next-pull-request key is a dux chord only while the agent pane is
    /// not taking typing. Typed at a live agent it reaches the child the way
    /// an unbound chord does, the band stays where it was, and neither the
    /// band nor the footer offers the key; in scroll mode the same key steps
    /// the band and both offer it again.
    #[test]
    fn the_next_pull_request_key_reaches_a_typing_agent_and_steps_only_outside_typing() {
        let mut app = app_with_minimized_typeable_caret_child("");
        app.engine.agent_prs.insert(
            "session-1".to_string(),
            vec![
                found_pr("o/r", 418, PrState::Open, "First"),
                found_pr("o/r", 419, PrState::Open, "Second"),
            ],
        );
        let shown = |app: &App| app.current_pr_info().map(|pr| pr.number);
        let offers_step = |app: &App| {
            app.footer_hints_for(crate::keybindings::HintContext::Center)
                .iter()
                .any(|(_, label)| *label == "next PR")
        };
        let band = |app: &mut App| {
            let mut terminal = ratatui::Terminal::new(TestBackend::new(120, 30)).expect("terminal");
            terminal.draw(|frame| app.render(frame)).expect("draw");
            let buf = terminal.backend().buffer().clone();
            buf.content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let before = shown(&app);

        tap_center(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        wait_for_grid_row(&mut app, "READY^N");
        assert_eq!(shown(&app), before, "typing at the agent steps nothing");
        assert!(!offers_step(&app), "the footer must not offer the step key");
        let typing_band = band(&mut app);
        assert!(
            typing_band.contains("1/2") && !typing_band.contains("Ctrl-n next"),
            "{typing_band}"
        );

        let surface = app.selected_terminal_surface_id().expect("surface");
        app.scroll_mode.insert(surface);
        assert!(offers_step(&app), "scroll mode offers the step key again");
        assert!(band(&mut app).contains("1/2  Ctrl-n next"));
        tap_center(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_ne!(shown(&app), before, "outside typing the key steps the band");
    }

    /// Ctrl-c is the ONE chord the agent gets while typing minimized
    /// (decision: interrupting the agent quickly is the common intent). The
    /// forwarded 0x03 raises SIGINT in the child's foreground group, so the
    /// fixture child dying is the proof the byte arrived.
    #[test]
    fn ctrl_c_minimized_forwards_sigint_to_the_agent() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);

        let mut exited = false;
        for _ in 0..200 {
            if app
                .engine
                .providers
                .get_mut(TabIdRef::new(&slot_tab))
                .expect("provider")
                .try_wait()
                .is_some()
            {
                exited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            exited,
            "the forwarded Ctrl-c must reach the child as SIGINT and end it"
        );
        assert!(
            !matches!(app.prompt, PromptState::ConfirmQuit { .. }),
            "Ctrl-c while typeable belongs to the agent, never to Quit"
        );
    }

    /// An open prompt makes the pane non-typeable, so the bypass never runs and
    /// a dialog resolves Tab in its own scope whatever the option says: the
    /// delete confirmation's `ToggleSelection` still moves between Cancel and
    /// Delete over what was a typeable pane a keystroke ago.
    #[test]
    fn a_dialogs_tab_still_toggles_selection_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_edit_macros();
        tap_center(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
        assert_eq!(pending_delete_state(&app), Some(("greet", false)));
        app.engine.pty_input.remove(&session_id);

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_eq!(
            pending_delete_state(&app),
            Some(("greet", true)),
            "Tab must move the dialog's focus to the confirm button"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a dialog's Tab must not also reach the agent"
        );
    }

    /// The macro bar is handled before the bypass and makes the pane
    /// non-typeable besides, so its Tab completion survives the option too.
    #[test]
    fn the_macro_bars_tab_completion_still_works_when_the_option_is_on() {
        let mut app = app_with_minimized_typeable_agent();
        app.engine.config.ui.tab_reaches_agent = true;
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_macro_bar();
        assert!(app.macro_bar.is_some(), "test setup: the bar must be open");
        app.engine.pty_input.remove(&session_id);

        tap_center(&mut app, KeyCode::Tab, KeyModifiers::NONE);

        assert_eq!(
            app.macro_bar.as_ref().map(|bar| bar.input.text.as_str()),
            Some("greet"),
            "Tab must complete the macro name"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "the completing Tab must not also reach the agent"
        );
    }

    /// Fullscreen passes keys straight through and intercepts only the
    /// Interactive-scoped bindings, and the two pane chords are deliberately not
    /// in that scope: `cat -v` echoing `^O` and `^Y` is the proof they reached
    /// the child rather than moving panes behind the overlay.
    #[test]
    fn fullscreen_passes_the_pane_chords_through_to_the_agent() {
        let mut app = app_with_minimized_typeable_caret_child("");
        app.engine.config.ui.tab_reaches_agent = true;
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        assert!(
            app.interactive_patterns.match_sequence(&[0x0f]).is_none()
                && app.interactive_patterns.match_sequence(&[0x19]).is_none(),
            "test setup: neither chord may be an Interactive-scope intercept"
        );

        app.process_raw_input_bytes(&[0x0f]);
        wait_for_grid_row(&mut app, "READY^O");

        app.process_raw_input_bytes(&[0x19]);
        wait_for_grid_row(&mut app, "READY^O^Y");

        assert_eq!(
            app.focus,
            FocusPane::Center,
            "a chord the child consumed must not also move panes"
        );
    }

    /// In fullscreen a `CSI … u` key from the host is decoded and reaches the
    /// child as what a classic terminal would have sent for the same key, with
    /// Shift-Enter as the soft newline; classic bytes pass through unchanged.
    #[test]
    fn fullscreen_gives_a_classic_child_classic_keys() {
        for prelude in ["", "\\033[>1u"] {
            let mut app = fullscreen_caret_app(prelude, "cat -vt");
            app.process_raw_input_bytes(b"\x1b[13;2u");
            app.process_raw_input_bytes(b"\x1b[105;5u");
            app.process_raw_input_bytes(b"\x1b[108;6u");
            app.process_raw_input_bytes(b"\x1b[76;6u");
            app.process_raw_input_bytes(b"\x1b[120;3u");
            // Ctrl-]; Ctrl-\ is the macro bar's key here.
            app.process_raw_input_bytes(b"\x1b[93;5u");
            app.process_raw_input_bytes(b"\x1b[27u");
            app.process_raw_input_bytes(b"\x1b[120;9u");
            app.process_raw_input_bytes(b"\x1b[97;5:3u");
            app.process_raw_input_bytes(b"\x1b[97;5:2u");
            app.process_raw_input_bytes(&[0x0f]);
            // Ctrl-Alt-g only extends the Ctrl-g binding, so it reaches the child.
            app.process_raw_input_bytes(b"\x1b[103;7u");
            // The soft newline starts a new row under `cat -vt`.
            wait_for_grid_rows(&mut app, "READY\n^I^L^L^[x^]^[^A^O^[^G");
            assert_eq!(app.input_target, InputTarget::Agent);
        }
    }

    /// A release is dropped: it never reaches the child and never fires the
    /// binding its press would.
    #[test]
    fn fullscreen_drops_every_release_and_never_acts_on_one() {
        let mut app = fullscreen_caret_app("", "cat -v");
        app.process_raw_input_bytes(b"\x1b[97;5:3u");
        app.process_raw_input_bytes(b"\x1b[103;5:3u");
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "the release of the fullscreen toggle does not leave fullscreen"
        );
        app.process_raw_input_bytes(b"z");
        wait_for_grid_row(&mut app, "READYz");
        app.process_raw_input_bytes(b"\x1b[103;5u");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "the press of the fullscreen toggle sent as a Kitty key leaves fullscreen"
        );
    }

    /// A scroll key at the live edge falls through to the child: a
    /// classic-shaped sequence byte for byte, and a decoded key as its classic
    /// bytes.
    #[test]
    fn fullscreen_scroll_keys_that_fall_through_are_encoded_for_the_child() {
        let mut classic = fullscreen_caret_app("", "cat -v");
        classic.process_raw_input_bytes(b"\x1b[A");
        wait_for_grid_row(&mut classic, "READY^[[A");

        // On the alternate screen the child owns paging, so Page Up reaches it.
        let mut paging = fullscreen_caret_app("\\033[?1049h", "cat -v");
        paging.process_raw_input_bytes(b"\x1b[5~");
        wait_for_grid_row(&mut paging, "READY^[[5~");

        let mut rebound = fullscreen_caret_app("", "cat -v");
        rebound.bindings = bindings_with_overrides(&[(Action::ScrollLineUp, &["ctrl-shift-k"])]);
        rebound.interactive_patterns = rebound.bindings.interactive_byte_patterns();
        rebound.process_raw_input_bytes(b"\x1b[107;6u");
        wait_for_grid_row(&mut rebound, "READY^K");
    }

    /// A host in the Kitty protocol sends arrows and the other functional keys
    /// in their legacy shape with Caps Lock or Num Lock in the modifier. Such a
    /// key is read by meaning: the lock never stops a binding matching and never
    /// reaches the child, which gets the classic bytes. A classic modifier
    /// passes byte for byte.
    #[test]
    fn fullscreen_reads_a_legacy_key_with_lock_bits_by_meaning() {
        let mut app = fullscreen_caret_app("", "cat -v");
        // Up with Caps Lock, at the live edge: the line-scroll binding falls
        // through and the child gets a plain Up.
        app.process_raw_input_bytes(b"\x1b[1;65A");
        // Ctrl-Up with Caps Lock, and Ctrl-Delete with Num Lock.
        app.process_raw_input_bytes(b"\x1b[1;69A");
        app.process_raw_input_bytes(b"\x1b[3;133~");
        // Super-Up has no classic form and is dropped.
        app.process_raw_input_bytes(b"\x1b[1;9A");
        // A classic Ctrl-Up passes unchanged.
        app.process_raw_input_bytes(b"\x1b[1;5A");
        wait_for_grid_row(&mut app, "READY^[[A^[[1;5A^[[3;5~^[[1;5A");

        let mut bound = fullscreen_caret_app("", "cat -v");
        bound.bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["f5"])]);
        bound.interactive_patterns = bound.bindings.interactive_byte_patterns();
        bound.process_raw_input_bytes(b"\x1b[15;129~");
        assert_eq!(
            bound.input_target,
            InputTarget::None,
            "F5 with Num Lock still matches a binding on F5"
        );
    }

    /// A sequence shaped like an extended key that does not decode types
    /// nothing: the host's bytes would be escape-code garbage at a prompt, and
    /// a mangled modifier must not come back as a bare letter.
    #[test]
    fn fullscreen_drops_an_extended_key_it_cannot_read() {
        let mut app = fullscreen_caret_app("", "cat -v");
        for bad in [
            &b"\x1b[55296u"[..],
            b"\x1b[;5u",
            b"\x1b[99;256u",
            b"\x1b[1;999A",
        ] {
            app.process_raw_input_bytes(bad);
        }
        // `z` lands right after the prompt: nothing was typed before it.
        app.process_raw_input_bytes(b"z");
        wait_for_grid_row(&mut app, "READYz");
    }

    /// With extended keys off, fullscreen forwards the host's bytes as they
    /// are, a `CSI … u` key included.
    #[test]
    fn with_extended_keys_off_fullscreen_forwards_the_hosts_bytes() {
        let mut app = fullscreen_caret_app("", "cat -v");
        app.set_extended_keys(crate::keybindings::ExtendedKeys::Off);
        app.process_raw_input_bytes(b"\x1b[13;2u");
        app.process_raw_input_bytes(&[0x0f]);
        wait_for_grid_row(&mut app, "READY^[[13;2u^O");
    }

    /// The plain-char globals type instead of firing: `?` must not open help,
    /// and the bracket keys must be forwarded rather than resolved.
    #[test]
    fn question_mark_and_brackets_type_into_a_live_agent() {
        let mut app = app_with_minimized_typeable_agent();
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        for ch in ['?', '[', ']'] {
            app.engine.pty_input.remove(&session_id);
            tap_center(&mut app, KeyCode::Char(ch), KeyModifiers::NONE);
            assert!(
                app.engine.pty_input.contains_key(&slot_tab),
                "{ch:?} must be forwarded to the agent while typeable"
            );
        }
        assert!(
            app.help_scroll.is_none(),
            "? while typeable must type, not open the help overlay"
        );
    }

    /// `PgUp` minimized follows the fullscreen forwarding policy: a child that
    /// owns page keys (per `forward_scroll` / the alt screen) gets the bytes.
    #[test]
    fn pgup_minimized_forwards_to_a_page_owning_child() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        set_forward_scroll(&mut app, ForwardScroll::Always);

        tap_center(&mut app, KeyCode::PageUp, KeyModifiers::NONE);

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "PgUp must be forwarded to a page-owning child"
        );
        assert_eq!(
            app.selected_terminal_surface_client()
                .expect("provider")
                .scrollback_offset(),
            0,
            "a forwarded PgUp must not also scroll the host scrollback"
        );
    }

    /// The same key scrolls locally when the child does not own page keys.
    #[test]
    fn pgup_minimized_scrolls_locally_for_a_normal_buffer_child() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        set_forward_scroll(&mut app, ForwardScroll::Never);
        let mut fill = String::new();
        for n in 0..40 {
            let _ = writeln!(fill, "L{n:02}");
        }
        feed_until_history(&mut app, &fill, 18);
        app.set_focused_pty_size((24, 80));

        tap_center(&mut app, KeyCode::PageUp, KeyModifiers::NONE);

        assert!(
            app.selected_terminal_surface_client()
                .expect("provider")
                .scrollback_offset()
                > 0,
            "PgUp must scroll dux's own scrollback for a normal-buffer child"
        );
        assert!(
            !app.engine.pty_input.contains_key(&slot_tab),
            "a local page scroll must not stamp the typing window"
        );
    }

    /// The mutation guard on the stamp: a minimized keystroke must stamp the
    /// TYPING window under the focused surface id, and never the pointer one,
    /// so typed echo is not read as the agent working and the sidebar Typing
    /// glyph fires.
    #[test]
    fn minimized_typing_stamps_the_typing_window_for_the_focused_surface() {
        let mut app = app_with_minimized_typeable_agent();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

        tap_center(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);

        assert!(
            app.engine.pty_input.contains_key(&slot_tab),
            "a minimized keystroke must record input for echo suppression"
        );
        assert!(
            !app.engine.recent_pointer_input(&slot_tab),
            "typing must not stamp the pointer window"
        );
    }

    /// Ctrl-g maximizes the live, typeable pane: the toggle's up half.
    #[test]
    fn ctrl_g_maximizes_a_live_typeable_pane() {
        let mut app = app_with_minimized_typeable_agent();

        tap_center(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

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

    #[test]
    fn timed_out_bare_esc_can_exit_interactive() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
        let mut app = app_with_scrolled_back_pty();
        app.bindings = bindings;
        app.interactive_patterns = app.bindings.interactive_byte_patterns();

        app.process_raw_input_bytes(b"\x1b");
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "bare ESC is held until the ambiguity timeout resolves it"
        );
        assert_eq!(app.raw_input_buf, b"\x1b");

        app.process_raw_input_bytes(&[]);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "timed-out bare ESC should resolve as ToggleFullscreen"
        );
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
    }

    /// The forwarding path's bare-Esc resolve looks at the input once the
    /// ambiguity timeout has passed: a byte that arrived by then joins the
    /// Esc (Alt-x reaches the agent), and nothing waiting resolves it alone.
    #[test]
    fn the_bare_esc_resolve_reads_a_byte_waiting_after_the_timeout() {
        use std::io::Write;

        for (waiting, target) in [
            (&b"x"[..], InputTarget::Agent),
            (&b""[..], InputTarget::None),
        ] {
            let mut app = app_with_scrolled_back_pty();
            app.bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
            app.interactive_patterns = app.bindings.interactive_byte_patterns();
            app.process_raw_input_bytes(b"\x1b");

            let (mut writer, reader) = std::os::unix::net::UnixStream::pair().expect("socket pair");
            writer.write_all(waiting).expect("write");
            let mut buf = [0u8; 4096];
            app.resolve_pending_bare_esc(std::os::fd::AsFd::as_fd(&reader), &mut buf)
                .expect("resolve");

            assert_eq!(app.input_target, target, "waiting {waiting:?}");
            assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        }
    }

    #[test]
    fn raw_input_poll_without_a_selected_session_clears_transient_input_state() {
        let mut app = test_app(default_bindings());
        app.engine.sessions.clear();
        app.input_target = InputTarget::Agent;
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

        let (stand_in, _keyboard) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let terminal = std::os::fd::AsFd::as_fd(&stand_in);
        assert!(
            !app.poll_and_forward_raw_input(terminal)
                .expect("poll raw input")
        );

        assert_eq!(app.input_target, InputTarget::None);
        assert!(app.terminal_selection.is_none());
        assert!(!app.raw_paste.in_bracket);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert!(!app.raw_input_parser.in_bracket_paste());
    }

    #[test]
    fn raw_input_poll_without_provider_resets_state_and_reports_surface() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.raw_input_parser.feed_sequences(b"\x1b");
        app.raw_input_buf = b"\x1b".to_vec();

        let (stand_in, _keyboard) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let terminal = std::os::fd::AsFd::as_fd(&stand_in);
        assert!(
            !app.poll_and_forward_raw_input(terminal)
                .expect("poll raw input")
        );

        assert_eq!(app.input_target, InputTarget::None);
        assert_eq!(app.raw_input_parser.pending(), b"");
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
        assert_eq!(app.status.message(), "Agent disconnected.");
    }

    #[test]
    fn pending_esc_before_sgr_mouse_does_not_leave_printable_tail() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
        let mut app = app_with_scrolled_back_pty();
        app.bindings = bindings;
        app.interactive_patterns = app.bindings.interactive_byte_patterns();

        app.process_raw_input_bytes(b"\x1b\x1b[<35;138;12M");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "first ESC should exit interactive mode"
        );
        assert!(
            app.raw_input_buf.is_empty(),
            "SGR mouse report must not leave a [<...M printable remainder"
        );
    }

    #[test]
    fn fragmented_pending_esc_before_sgr_mouse_does_not_leave_printable_tail() {
        let mut app = app_with_scrolled_back_pty();

        app.process_raw_input_bytes(b"\x1b");
        assert_eq!(app.raw_input_buf, b"\x1b");

        app.process_raw_input_bytes(b"\x1b[<35;");
        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "default bindings should keep interactive mode active"
        );
        assert_eq!(
            app.raw_input_buf, b"\x1b[<35;",
            "incomplete mouse report should stay pending with its ESC prefix"
        );

        app.process_raw_input_bytes(b"138;12M");
        assert!(
            app.raw_input_buf.is_empty(),
            "completed mouse report must not leave a [<...M printable remainder"
        );
    }

    #[test]
    fn app_preserves_alt_key_before_timeout_resolution() {
        let bindings = bindings_with_overrides(&[(Action::ToggleFullscreen, &["esc"])]);
        let mut app = app_with_scrolled_back_pty();
        app.bindings = bindings;
        app.interactive_patterns = app.bindings.interactive_byte_patterns();

        app.process_raw_input_bytes(b"\x1b");
        app.process_raw_input_bytes(b"x");

        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "ESC followed by a key should stay an Alt-key sequence"
        );
        assert!(
            app.raw_input_buf.is_empty(),
            "Alt-key sequence should be complete, not a pending bare ESC"
        );
    }

    #[test]
    fn scrolled_back_suppresses_macro_bar() {
        let mut app = app_with_scrolled_back_pty();

        // Add a macro so OpenMacroBar would normally open the bar.
        app.engine.config.macros.entries.insert(
            "test".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        // Find the byte pattern for OpenMacroBar (Ctrl-\, which is 0x1c).
        let matched = app.interactive_patterns.match_sequence(&[0x1c]);
        assert_eq!(
            matched.map(|(a, _)| a),
            Some(Action::OpenMacroBar),
            "Ctrl-\\ should resolve to OpenMacroBar"
        );

        let result = app.process_raw_input_bytes(&[0x1c]);
        assert!(!result);
        assert!(
            app.macro_bar.is_none(),
            "macro bar must not open when scrolled back"
        );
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

    // ── Loading-phase fullscreen-toggle tests ──────────────────────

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

    #[test]
    fn confirm_delete_terminal_removes_terminal() {
        let mut app = test_app(default_bindings());
        app.show_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let terminal_id = app.active_terminal_id.clone().expect("the new terminal");

        app.prompt = PromptState::ConfirmDeleteTerminal {
            attached: Vec::new(),
            whole_row: None,
            terminal_id: terminal_id.clone(),
            terminal_label: "test".to_string(),
            foreground_cmd: None,
            focus: ConfirmFocus::Confirm,
        };

        // Refused while a browser that was looking at it has just lost its
        // connection: the dialog stays open naming who, with focus back on
        // Cancel, and the terminal keeps running.
        let session_id = app.engine.sessions[0].id.clone();
        crate::app::test_support::lost_while_looking_from_a_browser(
            &app,
            &terminal_id,
            &session_id,
        );
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);
        match &app.prompt {
            PromptState::ConfirmDeleteTerminal {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the close dialog stays open, got {other:?}"),
        }
        assert_eq!(app.engine.companion_terminals.len(), 1);

        // Confirming again closes it over them.
        app.resolve_confirm_delete_terminal(ConfirmAnswer::Confirm);

        assert!(
            app.engine.companion_terminals.is_empty(),
            "terminal should be removed after confirm"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn cancel_delete_terminal_keeps_terminal() {
        let mut app = test_app(default_bindings());
        app.show_companion_terminal();

        assert_eq!(app.engine.companion_terminals.len(), 1);
        let terminal_id = app.active_terminal_id.clone().expect("the new terminal");

        app.prompt = PromptState::ConfirmDeleteTerminal {
            attached: Vec::new(),
            whole_row: None,
            terminal_id,
            terminal_label: "test".to_string(),
            foreground_cmd: None,
            focus: ConfirmFocus::Cancel,
        };

        app.resolve_confirm_delete_terminal(ConfirmAnswer::Cancel);

        assert_eq!(
            app.engine.companion_terminals.len(),
            1,
            "terminal should remain after cancel"
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn closing_the_selected_terminal_row_leaves_the_cursor_off_it() {
        let mut app = test_app(default_bindings());
        add_terminal(
            &mut app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        app.focus = FocusPane::Left;
        app.reselect_left_terminal("term-1");

        app.do_delete_terminal("term-1");

        assert!(
            !app.engine.companion_terminals.contains_key("term-1"),
            "the terminal is closed"
        );
        assert!(
            !app.left_rows
                .contains(&LeftRow::Terminal("term-1".to_string()))
        );
        assert_eq!(app.selected_terminal_row(), None);
    }

    // ---------------------------------------------------------------
    // Bracket paste and input batching tests
    // ---------------------------------------------------------------

    /// Fullscreen raw-path fixture: the same live `cat -v` child as
    /// `typeable_app_with_paste_child`, flipped into fullscreen interactive
    /// mode so bytes travel through `process_raw_input_bytes`.
    fn fullscreen_app_with_paste_child(decsets: &str) -> crate::app::App {
        let mut app = typeable_app_with_paste_child(decsets);
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;
        app
    }

    /// A raw-path (fullscreen) paste to a child that enabled DECSET 2004 is
    /// forwarded wrapped and verbatim: markers intact, LF endings untouched.
    #[test]
    fn raw_path_paste_to_a_2004_child_forwards_the_wrapped_paste_verbatim() {
        let mut app = fullscreen_app_with_paste_child("\\033[?2004h");
        let mut ready = false;
        for _ in 0..400 {
            if app
                .selected_terminal_surface_client()
                .is_some_and(dux_core::pty::PtyClient::has_bracketed_paste)
            {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ready, "the child never enabled bracketed paste");

        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"hi\nyou");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&input);

        // `cat -v` renders ESC as `^[` and CR as `^M`; the LF stays a real
        // line feed, so the body must arrive with no `^M` in it.
        let rendered = wait_for_paste_echo(&app, "you^[[201~");
        assert!(
            rendered.contains("[200~hi"),
            "the open marker must precede the verbatim body; got {rendered:?}"
        );
        assert!(
            !rendered.contains("hi^M"),
            "a 2004 child's paste keeps its LF endings; got {rendered:?}"
        );
    }

    /// A raw-path paste to a child WITHOUT DECSET 2004 arrives unwrapped
    /// (no literal markers typed at it) with LF endings normalized to CR,
    /// mirroring the windowed `paste_to_center_pty` semantics.
    #[test]
    fn raw_path_paste_to_a_non_2004_child_is_unwrapped_with_cr_endings() {
        let mut app = fullscreen_app_with_paste_child("");

        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"a\nb");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&input);

        let rendered = wait_for_paste_echo(&app, "a^Mb");
        assert!(
            !rendered.contains("[200~") && !rendered.contains("[201~"),
            "a non-2004 child must never see the literal markers; got {rendered:?}"
        );
    }

    /// A CR-LF pair inside the paste collapses to ONE carriage return, even
    /// when the pair is split across two stdin reads.
    #[test]
    fn raw_path_paste_crlf_split_across_reads_collapses_to_one_cr() {
        let mut app = fullscreen_app_with_paste_child("");

        let mut first = Vec::new();
        first.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        first.extend_from_slice(b"x\r");
        app.process_raw_input_bytes(&first);

        let mut second = Vec::new();
        second.extend_from_slice(b"\ny");
        second.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&second);

        let rendered = wait_for_paste_echo(&app, "x^My");
        assert!(
            !rendered.contains("x^M^My"),
            "CR-LF must not double into CR-CR; got {rendered:?}"
        );
    }

    #[test]
    fn bracket_paste_skips_intercept_matching() {
        // Ctrl-g (0x07) normally triggers ToggleFullscreen. Inside a
        // bracket paste it should be forwarded, not intercepted.
        // (The `cat` child never enables DECSET 2004, so on this path the
        // markers are stripped and only the body is forwarded; the byte
        // under test is the body.)
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        // Spawn a real PTY so write_bytes has somewhere to go.
        install_cat_pty(&mut app);
        // Wait for the shell to produce output so has_output() is true.
        std::thread::sleep(std::time::Duration::from_millis(100));

        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.push(0x07); // Ctrl-g, which would be ToggleFullscreen outside paste
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);

        let result = app.process_raw_input_bytes(&input);
        assert!(!result, "should not request exit");

        assert_eq!(
            app.input_target,
            InputTarget::Agent,
            "Ctrl-g inside bracket paste must not exit interactive mode"
        );
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
    }

    #[test]
    fn raw_focus_sequences_update_focus_state_and_are_not_forwarded() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        let grace = std::time::Duration::from_secs(3);

        // Focus-out: the terminal window is unfocused, so viewing must stop.
        app.process_raw_input_bytes(b"\x1b[O");
        assert!(
            !app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), grace),
            "a focus-out report must flip the state to unfocused"
        );

        // Focus-in: a genuine unfocused->focused transition. With zero grace
        // (passed to should_stamp_viewed below) stamping resumes immediately.
        app.process_raw_input_bytes(b"\x1b[I");
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO),
            "a focus-in report must flip the state back to focused"
        );

        assert!(
            app.engine.pty_input.is_empty(),
            "focus reports must never be forwarded to the child PTY"
        );
    }

    #[test]
    fn raw_focus_gained_on_fresh_app_confirms_fail_open_with_no_grace() {
        // A fresh App has never seen a focus event, so it fails open (assumes
        // focused). The very first raw focus report being a focus-in simply
        // confirms that assumption; it must not start a grace window, so
        // stamping is immediate under any grace, including a nonzero one.
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        app.process_raw_input_bytes(b"\x1b[I");
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::from_secs(3)),
            "the first-ever focus-in report must not start a grace window"
        );
    }

    #[test]
    fn raw_focus_bytes_inside_bracketed_paste_are_forwarded_verbatim() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        // Paste-start + a literal ESC[I + paste-end: the ESC[I is pasted user
        // data, not a host focus report, so it must forward and must NOT touch
        // the focus state.
        let mut input = Vec::new();
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        input.extend_from_slice(b"\x1b[I");
        input.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&input);

        // Focus state untouched: still fail-open (stamps under any grace).
        assert!(
            app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::from_secs(3)),
            "a focus sequence inside a bracketed paste must not change focus state"
        );
        assert!(
            !app.engine.pty_input.is_empty(),
            "bracketed-paste content, including literal ESC[I, must forward to the PTY"
        );
    }

    #[test]
    fn host_device_reports_are_dropped_instead_of_typed_at_the_child() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        for report in [
            &b"\x1b]11;rgb:0000/0000/0000\x07"[..],
            b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\",
            b"\x1b[?1;2c",
            b"\x1b[0n",
            b"\x1b[?2004;2$y",
            b"\x1b[8;24;80t",
        ] {
            app.process_raw_input_bytes(report);
            assert!(
                app.engine.pty_input.is_empty(),
                "the host's answer {:?} must not reach the child",
                String::from_utf8_lossy(report),
            );
        }

        // The same bytes inside a bracketed paste are user data and forward.
        let mut pasted = Vec::new();
        pasted.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        pasted.extend_from_slice(b"\x1b]11;rgb:0000/0000/0000\x07");
        pasted.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&pasted);
        assert!(
            !app.engine.pty_input.is_empty(),
            "a report-shaped bracketed paste is user data and must still forward"
        );
    }

    #[test]
    fn bracket_paste_state_tracks_across_calls() {
        // If the paste start marker arrives in one read and the end
        // marker in the next, in_bracket_paste must persist.
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;

        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        // First chunk: start marker + some text.
        let mut chunk1 = Vec::new();
        chunk1.extend_from_slice(crate::raw_input::BRACKET_PASTE_START);
        chunk1.extend_from_slice(b"abc");
        app.process_raw_input_bytes(&chunk1);
        assert!(
            app.raw_paste.in_bracket,
            "should be in bracket paste after start marker"
        );

        let mut chunk2 = Vec::new();
        chunk2.extend_from_slice(b"def");
        chunk2.extend_from_slice(crate::raw_input::BRACKET_PASTE_END);
        app.process_raw_input_bytes(&chunk2);
        assert!(
            !app.raw_paste.in_bracket,
            "should exit bracket paste after end marker"
        );
    }

    #[test]
    fn bracket_paste_state_reset_on_exit_interactive() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::Agent;

        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        app.raw_paste.in_bracket = true;

        app.raw_paste.in_bracket = false;
        app.process_raw_input_bytes(b"\x07");

        assert!(!app.raw_paste.in_bracket, "should be reset after exit");
        assert_eq!(app.input_target, InputTarget::None);
    }

    #[test]
    fn forward_batching_sends_all_bytes() {
        // Verify that multiple plain characters are forwarded to the PTY
        // (they should be batched into a single write, but we can at
        // least verify the bytes arrive by reading them back).
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;

        install_cat_pty(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));

        let input = vec![b'x'; 100];
        let result = app.process_raw_input_bytes(&input);
        assert!(!result);
        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.raw_input_buf, Vec::<u8>::new());
    }

    fn app_with_two_macros() -> App {
        let mut app = test_app(default_bindings());
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.engine.config.macros.entries.insert(
            "farewell".to_string(),
            crate::config::MacroEntry {
                text: "goodbye".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_edit_macros();
        app
    }

    fn app_with_two_macros_bound(bindings: RuntimeBindings) -> App {
        let mut app = test_app(bindings);
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.engine.config.macros.entries.insert(
            "farewell".to_string(),
            crate::config::MacroEntry {
                text: "goodbye".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.open_edit_macros();
        app
    }

    fn macro_list_selected(app: &App) -> usize {
        match &app.prompt {
            PromptState::EditMacros { selected, .. } => *selected,
            other => panic!("expected the macro list, got {other:?}"),
        }
    }

    #[test]
    fn macro_list_moves_its_selection_with_the_bound_movement_key() {
        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[
            (Action::MoveDown, &["ctrl-n"]),
            (Action::MoveUp, &["ctrl-e"]),
        ]));
        assert_eq!(macro_list_selected(&app), 0);
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
            .expect("handle rebound move-down");
        assert_eq!(
            macro_list_selected(&app),
            1,
            "the macro list must resolve movement through the bindings, not hardcode j/Down"
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .expect("handle rebound move-up");
        assert_eq!(macro_list_selected(&app), 0);
    }

    #[test]
    fn macro_list_closes_and_confirms_through_the_bindings() {
        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[
            (Action::Confirm, &["ctrl-y"]),
            (Action::CloseOverlay, &["ctrl-q"]),
        ]));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL))
            .expect("handle rebound confirm");
        assert!(
            matches!(
                app.prompt,
                PromptState::EditMacros {
                    editing: Some(_),
                    ..
                }
            ),
            "the rebound confirm key must open the selected macro for editing"
        );

        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[(
            Action::CloseOverlay,
            &["ctrl-q"],
        )]));
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .expect("handle rebound close");
        assert!(
            matches!(app.prompt, PromptState::None),
            "the rebound close key must close the macro list"
        );
    }

    #[test]
    fn macro_list_new_and_delete_are_bindings_not_hardcoded_letters() {
        let mut app =
            app_with_two_macros_bound(bindings_with_overrides(&[(Action::NewMacro, &["ctrl-t"])]));
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL))
            .expect("handle rebound new-macro");
        assert!(
            matches!(
                app.prompt,
                PromptState::EditMacros {
                    editing: Some(ref state),
                    ..
                } if state.id.is_none()
            ),
            "the rebound new-macro key must open a blank editor"
        );

        let mut app = app_with_two_macros_bound(bindings_with_overrides(&[(
            Action::DeleteMacro,
            &["ctrl-x"],
        )]));
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL))
            .expect("handle rebound delete-macro");
        assert_eq!(
            pending_delete_state(&app).map(|(name, _)| name),
            Some("greet")
        );
    }

    #[test]
    fn macro_list_rows_are_clickable() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let mut app = app_with_two_macros_bound(default_bindings());
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");

        let OverlayMouseLayout::EditMacroList { list, .. } = app.overlay_layout.active else {
            panic!(
                "the macro list must publish its rows, got {:?}",
                app.overlay_layout.active
            );
        };
        // Coordinates come from the published rect, never from a string offset.
        let second_row = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list.x + 2,
            row: list.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(second_row);
        assert_eq!(
            macro_list_selected(&app),
            1,
            "clicking a macro row must select it"
        );
    }

    #[test]
    fn macro_delete_key_stages_confirmation_without_mutating_config() {
        let mut app = app_with_two_macros();

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");

        assert_eq!(pending_delete_state(&app), Some(("greet", false)));
        assert_eq!(
            app.engine.config.macros.entries.len(),
            2,
            "macro must not be removed from config until confirmed"
        );
        assert!(app.engine.config.macros.entries.contains_key("greet"));
    }

    #[test]
    fn macro_delete_esc_clears_pending_without_deleting() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        assert!(pending_delete_state(&app).is_some());

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("handle esc");

        assert!(pending_delete_state(&app).is_none());
        assert!(
            matches!(app.prompt, PromptState::EditMacros { .. }),
            "macro editor should remain open after dismissing the confirm dialog"
        );
        assert_eq!(app.engine.config.macros.entries.len(), 2);
    }

    #[test]
    fn macro_delete_tab_toggles_confirm_button_focus() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        assert_eq!(pending_delete_state(&app), Some(("greet", false)));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        assert_eq!(pending_delete_state(&app), Some(("greet", true)));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        assert_eq!(pending_delete_state(&app), Some(("greet", false)));
    }

    #[test]
    fn macro_delete_enter_on_cancel_is_noop() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("handle enter");

        assert!(pending_delete_state(&app).is_none());
        assert_eq!(app.engine.config.macros.entries.len(), 2);
        assert!(app.engine.config.macros.entries.contains_key("greet"));
    }

    #[test]
    fn macro_delete_enter_on_delete_removes_and_persists() {
        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("handle enter");

        assert!(pending_delete_state(&app).is_none());
        assert!(
            !app.engine.config.macros.entries.contains_key("greet"),
            "macro should be removed from in-memory config"
        );
        assert_eq!(app.engine.config.macros.entries.len(), 1);

        if let PromptState::EditMacros { entries, .. } = &app.prompt {
            assert!(
                entries.iter().all(|(n, _, _)| n != "greet"),
                "EditMacros snapshot should reflect the deletion"
            );
        } else {
            panic!("expected EditMacros prompt after resolving delete");
        }

        assert!(
            config_path.exists(),
            "config file should have been written to disk"
        );
        let disk = std::fs::read_to_string(&config_path).expect("read config");
        assert!(
            !disk.contains("greet"),
            "deleted macro should not appear in saved config"
        );
    }

    #[test]
    fn macro_delete_surfaces_save_failure_on_status_line() {
        let mut app = app_with_two_macros();
        // Point the config writer at a nonexistent path so save_eager fails.
        // (Changing paths.config_path alone does not affect save_eager because
        // the queue was already initialised with the original path; we must
        // replace the writer itself.)
        app.engine.config_writer =
            dux_core::config_queue::ConfigWriteQueue::new("/nonexistent/dir/cfg.toml".into());

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("handle enter");

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "save failure should produce an error-toned status message"
        );
        let msg = app.status.message();
        assert!(
            msg.contains("greet"),
            "status message should name the affected macro, got: {msg}"
        );
        assert!(
            msg.to_lowercase().contains("config"),
            "status message should mention config, got: {msg}"
        );
    }

    #[test]
    fn macro_delete_space_activates_focused_button() {
        let mut app = app_with_two_macros();
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");

        // Space on Cancel (default focus) should cancel without deleting.
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle space");
        assert!(pending_delete_state(&app).is_none());
        assert_eq!(app.engine.config.macros.entries.len(), 2);

        // Now re-open and focus Delete, then Space should remove.
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            .expect("handle d");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("handle tab");
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle space");

        assert!(pending_delete_state(&app).is_none());
        assert!(!app.engine.config.macros.entries.contains_key("greet"));
    }

    /// Open the macro editor on the selected macro and put the body under the
    /// cursor, ready to type into.
    fn open_macro_editor_on_body(app: &mut App) {
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("open the editor on the selected macro");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("move focus to the body");
        let engage = app
            .bindings
            .first_key_reaching(Action::EngageCommitInput, |_| true)
            .expect("an engage binding");
        app.handle_key(press(engage)).expect("engage the body");
    }

    /// The text stored in config for a macro, or `None` when it is absent.
    fn macro_text(app: &App, name: &str) -> Option<String> {
        app.engine
            .config
            .macros
            .entries
            .get(name)
            .map(|entry| entry.text.clone())
    }

    #[test]
    fn macro_edit_escape_from_the_body_cancels_and_leaves_config_untouched() {
        // Escape must ABANDON the edit, exactly like every other text surface
        // in dux, so there is a way to back out of a change.
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, "!");

        // First Escape leaves the body's edit mode; the second cancels the edit.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("first esc");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("second esc");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello"),
            "cancelling must leave the previously saved macro body untouched"
        );
        assert!(
            matches!(app.prompt, PromptState::EditMacros { .. }),
            "cancelling the edit returns to the macro list, it does not close the modal"
        );
    }

    /// Point focus at `focus` without going through the keyboard, so a test can
    /// start from any control.
    fn set_macro_focus(app: &mut App, focus: MacroEditFocus) {
        match &mut app.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                ..
            } => state.focus = focus,
            other => panic!("expected an open macro editor, got {other:?}"),
        }
    }

    /// Open the editor on the selected macro, leaving focus where it lands.
    fn open_macro_editor(app: &mut App) {
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("open the editor on the selected macro");
    }

    #[test]
    fn macro_edit_save_writes_the_macro_and_cancel_does_not() {
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " there");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello there"),
            "Save must write the edited body to config"
        );

        // And now the same edit, abandoned through Cancel.
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " again");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Cancel);
        app.handle_key(key(KeyCode::Enter))
            .expect("activate Cancel");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello there"),
            "Cancel must not write anything"
        );
        assert!(
            !macro_editing_is_open(&app),
            "Cancel returns to the macro list"
        );

        // The editor's own save moved the list on, so a second save of its
        // own still goes through. (The list re-sorted on save; point it back
        // at the same macro.)
        let select_greet = |app: &mut App| {
            if let PromptState::EditMacros {
                entries, selected, ..
            } = &mut app.prompt
            {
                *selected = entries.iter().position(|(n, _, _)| n == "greet").unwrap();
            }
        };
        select_greet(&mut app);
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, "!");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");
        assert_eq!(macro_text(&app, "greet").as_deref(), Some("hello there!"));

        // Another surface changes the list while the editor is open: the save
        // is refused, the edit stays open with the typed text, and the line
        // says how to see the change.
        app.engine.config.macros.entries.insert(
            "deploy".to_string(),
            crate::config::MacroEntry {
                text: "ship it".to_string(),
                surface: crate::config::MacroSurface::Terminal,
            },
        );
        select_greet(&mut app);
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " late");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");

        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello there!"),
            "a refused save writes nothing"
        );
        assert!(macro_editing_is_open(&app), "the editor stays open");
        assert!(
            macro_edit(&app).text_input.text.ends_with(" late"),
            "the typed text is kept"
        );
        let line = app.status.text();
        assert!(line.contains("changed since"), "{line}");
        assert!(line.contains("open it again"), "{line}");
    }

    #[test]
    fn macro_edit_confirm_engages_the_unengaged_body_and_saves_from_elsewhere() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);
        set_macro_focus(&mut app, MacroEditFocus::Text);

        app.handle_key(key(KeyCode::Enter)).expect("confirm");

        assert_eq!(
            app.input_target,
            InputTarget::MacroText,
            "the confirm key must ENGAGE the body, not save from it"
        );
        assert!(
            macro_editing_is_open(&app),
            "engaging leaves the editor open"
        );

        // From the single-line name field the confirm key still submits: Enter
        // is unambiguous there, nothing competes for it.
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Name);
        app.handle_key(key(KeyCode::Enter)).expect("confirm");
        assert!(
            !macro_editing_is_open(&app),
            "the confirm key still submits from a single-line field"
        );
    }

    #[test]
    fn macro_edit_movement_keys_work_while_focus_sits_on_the_unengaged_body() {
        // The body owns no keys until it is engaged, so a movement key parked on
        // it must still move focus rather than being swallowed as content.
        for movement in [KeyCode::Left, KeyCode::Right, KeyCode::Char('h')] {
            let mut app = app_with_two_macros();
            open_macro_editor(&mut app);
            set_macro_focus(&mut app, MacroEditFocus::Text);
            let before = macro_edit(&app).text_input.text.clone();

            app.handle_key(key(movement)).expect("movement key");

            assert_ne!(
                macro_focus(&app),
                MacroEditFocus::Text,
                "{movement:?} must move focus off the unengaged body"
            );
            assert_eq!(
                macro_edit(&app).text_input.text,
                before,
                "{movement:?} must not change the body"
            );
        }
    }

    fn macro_editing_is_open(app: &App) -> bool {
        matches!(
            &app.prompt,
            PromptState::EditMacros {
                editing: Some(_),
                ..
            }
        )
    }

    #[test]
    fn macro_edit_movement_keys_cycle_focus_both_ways_and_change_no_value() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);

        let before = macro_edit(&app).clone();
        assert_eq!(macro_focus(&app), MacroEditFocus::Name);

        // Forwards through every stop and back to the start.
        for expected in MACRO_FOCUS_ORDER
            .iter()
            .skip(1)
            .chain([&MacroEditFocus::Name])
        {
            app.handle_key(key(KeyCode::Tab)).expect("focus forward");
            assert_eq!(macro_focus(&app), *expected, "forward focus order");
        }

        // Backwards through every stop and back to the start.
        // Reversing the visual order from `Name` is exactly the order back.
        for expected in MACRO_FOCUS_ORDER.iter().rev() {
            app.handle_key(key(KeyCode::BackTab)).expect("focus back");
            assert_eq!(macro_focus(&app), *expected, "reverse focus order");
        }

        let after = macro_edit(&app);
        assert_eq!(after.name_input.text, before.name_input.text, "name intact");
        assert_eq!(after.text_input.text, before.text_input.text, "body intact");
        assert_eq!(after.surface, before.surface, "surface intact");
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "movement never engages the body"
        );
    }

    #[test]
    fn macro_edit_space_acts_on_the_focused_control() {
        let mut app = app_with_two_macros();

        // A text field takes the space as a character.
        open_macro_editor(&mut app);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(macro_edit(&app).name_input.text, "greet ");

        // The UNENGAGED body is not a typing surface, so it takes no space.
        set_macro_focus(&mut app, MacroEditFocus::Text);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(
            macro_edit(&app).text_input.text,
            "hello",
            "an unengaged body swallows nothing"
        );
        // Engaged, it takes the space as content like any other character.
        app.handle_key(key(KeyCode::Enter))
            .expect("engage the body");
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(macro_edit(&app).text_input.text, "hello ");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");

        // The selector advances.
        set_macro_focus(&mut app, MacroEditFocus::Surface);
        let before = macro_edit(&app).surface;
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(macro_edit(&app).surface, before.next());

        // The buttons activate. Cancel first, so nothing is written.
        set_macro_focus(&mut app, MacroEditFocus::Cancel);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert!(!macro_editing_is_open(&app), "Space cancelled");
        assert_eq!(macro_text(&app, "greet").as_deref(), Some("hello"));

        open_macro_editor(&mut app);
        set_macro_focus(&mut app, MacroEditFocus::Text);
        app.handle_key(key(KeyCode::Enter))
            .expect("engage the body");
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert!(!macro_editing_is_open(&app), "Space saved");
        assert_eq!(macro_text(&app, "greet").as_deref(), Some("hello "));
    }

    #[test]
    fn macro_edit_surface_selector_is_reachable_from_every_focus_position() {
        for start in MACRO_FOCUS_ORDER {
            let mut app = app_with_two_macros();
            open_macro_editor(&mut app);
            set_macro_focus(&mut app, start);
            let before = macro_edit(&app).surface;

            // Walk forward until the selector has focus.
            for _ in 0..MACRO_FOCUS_ORDER.len() {
                if macro_focus(&app) == MacroEditFocus::Surface {
                    break;
                }
                app.handle_key(key(KeyCode::Tab)).expect("focus forward");
            }
            assert_eq!(
                macro_focus(&app),
                MacroEditFocus::Surface,
                "the selector must be reachable from {start:?}"
            );

            app.handle_key(key(KeyCode::Char(' '))).expect("space");
            assert_eq!(
                macro_edit(&app).surface,
                before.next(),
                "the selector must be changeable from {start:?}"
            );
        }
    }

    #[test]
    fn macro_edit_engaged_body_takes_enter_as_a_newline_and_escape_only_exits_edit_mode() {
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        assert_eq!(
            app.input_target,
            InputTarget::MacroText,
            "reaching the body engages it for typing"
        );

        type_chars(&mut app, "one");
        app.handle_key(key(KeyCode::Enter)).expect("newline");
        type_chars(&mut app, "two");
        assert_eq!(
            macro_edit(&app).text_input.text,
            "helloone\ntwo",
            "Enter is content in the engaged body, not a confirm"
        );

        app.handle_key(key(KeyCode::Esc)).expect("exit edit mode");

        assert_eq!(
            app.input_target,
            InputTarget::None,
            "Escape leaves edit mode"
        );
        assert!(
            macro_editing_is_open(&app),
            "Escape from edit mode leaves the modal open"
        );
        assert_eq!(
            macro_edit(&app).text_input.text,
            "helloone\ntwo",
            "leaving edit mode keeps the text"
        );
        assert_eq!(
            macro_focus(&app),
            MacroEditFocus::Text,
            "leaving edit mode keeps focus on the body"
        );
    }

    /// Render a real frame so the macro editor publishes its true hit rects.
    fn render_macro_editor(app: &mut App) -> super::super::OverlayMouseLayout {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        app.overlay_layout.active
    }

    fn macro_editor_rects(app: &mut App) -> (Rect, Rect, [Rect; 3], Rect, Rect) {
        match render_macro_editor(app) {
            OverlayMouseLayout::EditMacros {
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
            } => (
                name_input,
                text_input,
                surface_options,
                cancel_button,
                save_button,
            ),
            other => panic!("expected the macro editor layout, got {other:?}"),
        }
    }

    fn click_at(app: &mut App, rect: Rect) {
        let (x, y) = (rect.x + rect.width / 2, rect.y + rect.height / 2);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    }

    #[test]
    fn macro_edit_clicking_a_control_focuses_or_activates_it() {
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);

        let (name, text, surfaces, cancel, save) = macro_editor_rects(&mut app);

        // Clicking the body focuses it; clicking it again engages it.
        click_at(&mut app, text);
        assert_eq!(macro_focus(&app), MacroEditFocus::Text);
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "one click only focuses"
        );
        click_at(&mut app, text);
        assert_eq!(
            app.input_target,
            InputTarget::MacroText,
            "double click engages"
        );

        // Clicking the name field focuses it back (and leaves edit mode).
        click_at(&mut app, name);
        assert_eq!(macro_focus(&app), MacroEditFocus::Name);
        assert_eq!(app.input_target, InputTarget::None);

        // Clicking a selector option selects exactly that option.
        click_at(&mut app, surfaces[2]);
        assert_eq!(macro_edit(&app).surface, crate::config::MacroSurface::Both);
        assert_eq!(macro_focus(&app), MacroEditFocus::Surface);

        // Clicking Save writes it.
        let (_, _, _, _, save_now) = macro_editor_rects(&mut app);
        assert_eq!(save_now, save, "layout is stable across redraws");
        click_at(&mut app, save_now);
        assert!(!macro_editing_is_open(&app), "Save closed the editor");
        assert_eq!(
            app.engine.config.macros.entries["greet"].surface,
            crate::config::MacroSurface::Both,
            "Save wrote the clicked surface"
        );

        // Clicking Cancel abandons.
        open_macro_editor(&mut app);
        set_macro_focus(&mut app, MacroEditFocus::Text);
        app.handle_key(key(KeyCode::Char('X'))).expect("type");
        let (_, _, _, cancel_now, _) = macro_editor_rects(&mut app);
        assert_eq!(cancel_now, cancel, "layout is stable across redraws");
        click_at(&mut app, cancel_now);
        assert!(!macro_editing_is_open(&app), "Cancel closed the editor");
        assert_eq!(
            macro_text(&app, "greet").as_deref(),
            Some("hello"),
            "Cancel wrote nothing"
        );
    }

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

    #[test]
    fn macro_bar_enter_sends_text_without_bracket_paste_wrapping() {
        // Spawn a PTY running `cat -v` in raw mode. `-v` renders control
        // bytes as printable caret notation (`^[` for ESC), and raw mode
        // disables line discipline so bytes are visible immediately.
        // If the macro handler wraps the text in bracket-paste markers
        // (ESC[200~ ... ESC[201~), the terminal snapshot will contain
        // literal `^[[200` and `^[[201` strings. If the text is sent as-is,
        // only the macro text will appear.
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.input_target = InputTarget::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;

        // Give the shell a moment to enter raw mode and exec cat.
        std::thread::sleep(std::time::Duration::from_millis(250));

        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello-macro".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });

        app.handle_macro_bar_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert!(app.macro_bar.is_none(), "macro bar closes after send");
        assert_eq!(app.status.message(), "Sent macro \"greet\".");

        // Wait for cat to echo the bytes back into the embedded terminal.
        std::thread::sleep(std::time::Duration::from_millis(300));

        let provider = app.engine.providers.values().next().expect("provider");
        let snapshot = provider.snapshot();
        let rendered: String = snapshot
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            rendered.contains("hello-macro"),
            "terminal snapshot should contain raw macro text; got: {rendered:?}"
        );
        assert!(
            !rendered.contains("[200") && !rendered.contains("[201"),
            "macro text must not be wrapped in bracket-paste markers; got: {rendered:?}"
        );
    }

    #[test]
    fn macro_bar_enter_translates_newlines_to_alt_enter() {
        // Spawn a PTY running `cat -v` in raw mode. Control bytes render
        // as caret notation: ESC → `^[`, CR → `^M`. If newlines are sent
        // raw, `cat` would receive a literal LF which (even in raw mode)
        // would not become `^[^M` in the snapshot. If the translation
        // works, the `^[` and `^M` markers will appear between the two
        // halves of the macro text.
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.input_target = InputTarget::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;

        std::thread::sleep(std::time::Duration::from_millis(250));

        app.engine.config.macros.entries.insert(
            "multi".to_string(),
            crate::config::MacroEntry {
                text: "first\nsecond".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });

        app.handle_macro_bar_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert_eq!(app.status.message(), "Sent macro \"multi\".");

        std::thread::sleep(std::time::Duration::from_millis(300));

        let provider = app.engine.providers.values().next().expect("provider");
        let snapshot = provider.snapshot();
        let rendered: String = snapshot
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();

        assert!(
            rendered.contains("first") && rendered.contains("second"),
            "both halves of the macro text should be visible; got: {rendered:?}"
        );
        assert!(
            rendered.contains("^[") && rendered.contains("^M"),
            "newline should have been translated to ESC+CR (`^[^M`); got: {rendered:?}"
        );
    }

    /// Shared fixture for the minimized macro-bar tests: a live `cat -v` PTY
    /// under the session-slot tab, center focused, WINDOWED (no fullscreen
    /// overlay, no interactive input target), one agent-surface macro.
    fn minimized_typeable_app_with_macro() -> crate::app::App {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "stty raw -echo; exec cat -v".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), client);
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;
        app.input_target = InputTarget::None;
        app.fullscreen_overlay = FullscreenOverlay::None;
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello-macro".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        // Give the shell a moment to enter raw mode and exec cat.
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(app.center_typeable(), "fixture must start typeable");
        app
    }

    /// The macro bar's chord has Center scope, so it opens
    /// while typing into the MINIMIZED pane (the chord is dux's; the typing
    /// bypass never swallows it).
    #[test]
    fn ctrl_backslash_opens_the_macro_bar_while_typing_minimized() {
        let mut app = minimized_typeable_app_with_macro();

        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("handle ctrl-backslash");

        assert!(
            app.macro_bar.is_some(),
            "Ctrl-\\ must open the macro bar over the minimized typeable pane"
        );
    }

    /// A macro sent from the bar is somebody using the run, so a provider it
    /// quits inside the rapid-exit window came up and was ended on purpose: no
    /// failure is recorded, and the macro still does not light Typing.
    #[test]
    fn a_macro_bar_quit_inside_the_rapid_window_is_not_a_failed_run() {
        let mut app = test_app(default_bindings());
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_owned();
        let client = PtyClient::spawn(
            "sh",
            &["-c".to_string(), "read line; exit 0".to_string()],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn pty");
        app.engine.providers.insert(slot_tab.clone(), client);
        app.input_target = InputTarget::Agent;
        app.session_surface = crate::model::SessionSurface::Agent;
        app.engine.config.macros.entries.insert(
            "quit".to_string(),
            crate::config::MacroEntry {
                text: "/exit\n".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });

        app.handle_macro_bar_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status.message(), "Sent macro \"quit\".");
        assert!(
            !app.engine.is_typing(slot_tab.as_str()),
            "a macro marks the run as used without lighting Typing"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !app
            .engine
            .providers
            .get_mut(slot_tab.as_ref_id())
            .is_some_and(|c| c.is_exited() && c.try_wait().is_some())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the macro never quit the provider"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        app.engine.prune_exited_ptys();

        assert!(
            !app.engine.tab_last_run_failed(slot_tab.as_str()),
            "a run a macro quit came up, so its brief end is not a failure"
        );
    }

    /// Sending a macro from the minimized bar writes to the FOCUSED center
    /// surface's PTY, exactly as the fullscreen bar does.
    #[test]
    fn minimized_macro_bar_sends_to_the_focused_surface_pty() {
        let mut app = minimized_typeable_app_with_macro();
        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("open bar");
        assert!(app.macro_bar.is_some());

        // Enter goes through the ordinary handle_key ladder: the open bar
        // consumes it and sends the selected macro.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .expect("send macro");

        assert!(app.macro_bar.is_none(), "macro bar closes after send");
        assert_eq!(app.status.message(), "Sent macro \"greet\".");

        std::thread::sleep(std::time::Duration::from_millis(300));
        let provider = app.engine.providers.values().next().expect("provider");
        let rendered: String = provider
            .snapshot()
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            rendered.contains("hello-macro"),
            "the macro text must reach the focused surface's PTY; got: {rendered:?}"
        );
    }

    /// Escape closes the minimized macro bar and typing resumes: the pane is
    /// typeable again and the next plain key types into the agent.
    #[test]
    fn escape_closes_the_minimized_macro_bar_and_typing_resumes() {
        let mut app = minimized_typeable_app_with_macro();
        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("open bar");
        assert!(app.macro_bar.is_some());

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .expect("close bar");

        assert!(app.macro_bar.is_none(), "Esc must close the macro bar");
        assert!(
            app.center_typeable(),
            "typing must resume once the bar closes"
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            .expect("type after close");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let provider = app.engine.providers.values().next().expect("provider");
        let rendered: String = provider
            .snapshot()
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            rendered.contains('x'),
            "a plain key after closing the bar types into the agent; got: {rendered:?}"
        );
    }

    // -- Host paste routing (`App::handle_paste`) --

    /// A dormant center pane has no PTY to send to, so the Center-scope chord
    /// reports that instead of opening a bar whose send would go nowhere.
    #[test]
    fn minimized_macro_bar_needs_a_live_surface() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;
        // No provider inserted: the focused tab is dormant.
        app.engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello-macro".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL))
            .expect("handle ctrl-backslash");

        assert!(
            app.macro_bar.is_none(),
            "no macro bar over a dormant pane: there is nothing to send to"
        );
    }

    #[test]
    fn change_default_provider_after_booting_with_an_unconfigured_default_writes_the_file() {
        let mut app = test_app(default_bindings());
        std::fs::write(
            &app.engine.paths.config_path,
            "[defaults]\nprovider = \"gone\"\n",
        )
        .expect("write broken default");
        app.engine.config =
            dux_core::config::load_config_for_reload(&app.engine.paths).expect("load config");
        app.engine.retune_after_config_swap();
        assert_eq!(
            app.engine.config.missing_default_provider.as_deref(),
            Some("gone")
        );

        let pick = |app: &mut App, name: &str| {
            app.open_change_default_provider_prompt();
            match &mut app.prompt {
                PromptState::ChangeDefaultProvider(prompt) => {
                    prompt.selected = prompt
                        .options
                        .iter()
                        .position(|option| option.provider.as_str() == name)
                        .expect("option present");
                }
                other => panic!("expected change-default-provider prompt, got {other:?}"),
            }
            app.apply_change_default_provider();
        };

        pick(&mut app, "codex");
        let on_disk = std::fs::read_to_string(&app.engine.paths.config_path).expect("read");
        assert!(
            on_disk.contains("provider = \"codex\"") && !on_disk.contains("\"gone\""),
            "choosing codex must replace the broken default on disk:\n{on_disk}"
        );

        std::fs::write(
            &app.engine.paths.config_path,
            "[defaults]\nprovider = \"gone\"\n",
        )
        .expect("write broken default again");
        app.engine.config =
            dux_core::config::load_config_for_reload(&app.engine.paths).expect("reload config");
        app.engine.retune_after_config_swap();
        pick(&mut app, "claude");
        let on_disk = std::fs::read_to_string(&app.engine.paths.config_path).expect("read");
        assert!(
            on_disk.contains("provider = \"claude\"") && !on_disk.contains("\"gone\""),
            "choosing claude must repair the broken default on disk:\n{on_disk}"
        );
        assert_eq!(app.engine.config.missing_default_provider.as_deref(), None);
    }

    #[test]
    fn change_default_provider_rejects_current_selection_without_mutating_config() {
        let mut app = test_app(default_bindings());
        app.engine.config.defaults.provider = "codex".to_string();

        app.open_change_default_provider_prompt();
        match &mut app.prompt {
            PromptState::ChangeDefaultProvider(prompt) => {
                prompt.selected = prompt
                    .options
                    .iter()
                    .position(|option| option.is_current)
                    .expect("current option present");
            }
            other => panic!("expected change-default-provider prompt, got {other:?}"),
        }

        app.apply_change_default_provider();

        assert_eq!(app.engine.config.defaults.provider, "codex");
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .text()
                .contains("is already the global default provider")
        );
    }

    #[test]
    fn toggle_project_auto_reopen_persists_opt_out() {
        let mut app = test_app(default_bindings());
        // Flat model: resolves the selected agent's project (projects[0]).

        app.execute_command("toggle-project-auto-reopen-agents")
            .expect("toggle project auto-reopen");
        drain_until(&mut app, "project auto-reopen disabled status", |app| {
            app.status
                .text()
                .contains("Startup auto-reopen disabled for project")
        });

        assert_eq!(app.engine.projects[0].auto_reopen_agents, Some(false));
        let persisted = app
            .engine
            .session_store
            .load_projects()
            .expect("load projects");
        assert_eq!(persisted[0].auto_reopen_agents, Some(false));
        assert!(
            app.status
                .text()
                .contains("Startup auto-reopen disabled for project")
        );
    }

    #[test]
    fn toggle_agent_auto_reopen_persists_session_opt_out() {
        let mut app = test_app(default_bindings());

        app.execute_command("toggle-agent-auto-reopen")
            .expect("toggle agent auto-reopen");

        assert!(!app.engine.sessions[0].auto_reopen_enabled);
        let loaded = app
            .engine
            .session_store
            .load_sessions()
            .expect("load sessions");
        assert_eq!(loaded.len(), 1);
        assert!(!loaded[0].auto_reopen_enabled);
        assert!(
            app.status
                .text()
                .contains("Startup auto-reopen disabled for agent")
        );
    }

    #[test]
    fn header_shows_development_version_for_local_builds() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();

        assert!(
            rendered.contains("dux development"),
            "expected local build version label, got: {rendered}"
        );
    }

    #[test]
    fn confirm_close_extra_tab_closes_and_refocuses_the_slot_tab() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let tab_id = "tab-1".to_string();
        insert_extra_tab(&mut app, &session_id, &tab_id);
        app.engine
            .providers
            .insert(TabId::new(tab_id.clone()), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, &tab_id);
        let prompt = || PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: tab_id.clone(),
            provider_label: "Codex".to_string(),
            promoted_label: None,
            focus: ConfirmFocus::Confirm,
        };

        // While another surface's change holds the agent, the close is
        // refused and the line names that operation.
        app.engine
            .open_operation("op-held", dux_core::operations::OperationKind::AgentStop);
        app.engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Agent(session_id.clone()),
                )],
            )
            .unwrap();
        app.prompt = prompt();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");
        assert!(
            app.status.text().contains("op-held"),
            "{}",
            app.status.text()
        );
        assert!(app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)));
        app.engine.operations.finish(
            "op-held",
            dux_core::statusline::StatusTone::Info,
            "",
            None,
            std::time::Instant::now(),
        );

        // While a browser that was looking at the tab has just lost its
        // connection, the close is refused: the dialog stays open naming who,
        // with focus back on Cancel.
        crate::app::test_support::lost_while_looking_from_a_browser(&app, &tab_id, &session_id);
        app.prompt = prompt();
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");
        match &app.prompt {
            PromptState::ConfirmCloseTab {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1);
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the close dialog stays open, got {other:?}"),
        }
        assert!(app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)));

        // Moving to the override and pressing it closes the tab over them;
        // Space activates the focused button.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("move to the override");
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        assert!(
            !app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)),
            "closing an extra tab must delete its row"
        );
        assert_eq!(
            app.focused_tab_id(&session_id),
            app.engine.sessions[0].slot_tab_id().as_str(),
            "falls back to session-slot when no live sibling remains"
        );
    }

    #[test]
    fn closing_focused_tab_refocuses_live_sibling_not_dormant_main() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        // The session-slot tab is dormant (no provider). Two extra tabs, both live.
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        insert_extra_tab(&mut app, &session_id, "tab-2");
        app.engine
            .providers
            .insert(TabId::new("tab-2"), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, "tab-1");
        app.focus = FocusPane::Center;

        app.prompt = PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: "tab-1".to_string(),
            provider_label: "Codex".to_string(),
            promoted_label: None,
            focus: ConfirmFocus::Confirm,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        assert!(!app.engine.agent_tabs.contains_key(TabIdRef::new("tab-1")));
        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-2",
            "focus should land on the live sibling, not the dormant session-slot tab"
        );
        // An extra tab's close says which tab went, and nothing about a
        // successor, because the slot did not move.
        let status = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, text)| text);
        assert!(
            status.starts_with("Closed the Codex") && !status.contains("took its place"),
            "the line names the tab that went: {status}"
        );
    }

    /// The close gesture on the agent's FIRST tab confirms like any other, and
    /// the confirmation names the tab that will take the session slot.
    #[test]
    fn close_gesture_on_the_first_tab_confirms_and_names_its_successor() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, &slot_tab);

        app.close_focused_tab_prompt();

        assert!(
            matches!(
                &app.prompt,
                PromptState::ConfirmCloseTab {
                    tab_id,
                    promoted_label: Some(label),
                    focus,
                    ..
                } if tab_id == &slot_tab
                    // Both tabs run codex here, so the successor wears the
                    // strip's own disambiguating suffix: "Codex" would name
                    // either pill, "Codex 2" names the one taking over.
                    && label == "Codex 2"
                    && matches!(focus, ConfirmFocus::Cancel)
            ),
            "the first tab confirms and names its successor, got {:?}",
            app.prompt
        );
    }

    /// A browser that was looking only at the agent's terminal when its
    /// connection was lost is in the way of the whole row, so closing one of
    /// the agent's tabs from here is refused naming it: the dialog stays open
    /// on Cancel and the tab stays.
    #[test]
    fn closing_a_tab_is_refused_over_a_browser_that_was_looking_only_at_the_agents_terminal() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, "tab-1");
        crate::app::test_support::lost_while_looking_from_a_browser(&app, "term-7", &session_id);

        app.close_focused_tab_prompt();
        app.resolve_confirm_close_tab(ConfirmAnswer::Confirm);

        match &app.prompt {
            PromptState::ConfirmCloseTab {
                attached, focus, ..
            } => {
                assert_eq!(attached.len(), 1, "{attached:?}");
                assert_eq!(attached[0].address.as_deref(), Some("10.0.0.7"));
                assert_eq!(*focus, ConfirmFocus::Cancel);
            }
            other => panic!("the close dialog stays open, got {other:?}"),
        }
        assert!(app.engine.agent_tabs.contains_key(TabIdRef::new("tab-1")));
    }

    /// An agent's ONLY tab still cannot be closed: the engine refuses it, so
    /// the gesture says so on the status line rather than raising a
    /// confirmation for something that cannot happen.
    #[test]
    fn close_gesture_on_the_only_tab_refuses_on_the_status_line() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), spawn_test_provider(&worktree));
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, &slot_tab);

        app.close_focused_tab_prompt();

        assert!(matches!(app.prompt, PromptState::None), "no dialog opens");
        let status = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, text)| text);
        assert!(
            status == dux_core::agent_tabs::ONLY_TAB_CLOSE_REFUSAL,
            "the refusal is the one core-owned sentence, verbatim: {status}"
        );
        assert!(
            app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "the tab's PTY must survive the refused gesture"
        );
    }

    /// Confirming the close of the slot tab promotes the next tab in strip
    /// order, lands the user on it, and says so.
    #[test]
    fn confirming_the_first_tabs_close_promotes_the_next_tab_and_focuses_it() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        app.engine
            .session_store
            .upsert_session(&app.engine.sessions[0].clone())
            .expect("seed the session row");
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .session_store
            .insert_agent_tab(
                app.engine
                    .agent_tabs
                    .get(TabIdRef::new("tab-1"))
                    .expect("the seeded tab"),
            )
            .expect("seed the tab row");
        app.engine
            .providers
            .insert(TabId::new(slot_tab.clone()), spawn_test_provider(&worktree));
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, &slot_tab);

        app.prompt = PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: slot_tab.clone(),
            provider_label: "Claude".to_string(),
            promoted_label: Some("Codex".to_string()),
            focus: ConfirmFocus::Confirm,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        assert_eq!(
            app.engine.sessions[0].slot_tab_id().as_str(),
            "tab-1",
            "the sibling took the session slot"
        );
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new(&slot_tab)),
            "the closed tab's provider is gone"
        );
        assert!(
            app.engine.providers.contains_key(TabIdRef::new("tab-1")),
            "the promoted tab keeps the process it already had"
        );
        assert_eq!(
            app.focused_tab_id(&session_id),
            "tab-1",
            "focus follows the promotion"
        );
        let status = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, text)| text);
        assert!(
            status.contains("Closed the first tab, Codex.")
                && status.contains("Codex 2 took its place as the agent's first tab.")
                && status.contains("other tabs are still running"),
            "the line must name the promotion: {status}"
        );
    }

    #[test]
    fn ctrl_g_after_closing_tab_enters_live_sibling_without_relaunch() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        insert_extra_tab(&mut app, &session_id, "tab-1");
        app.engine
            .providers
            .insert(TabId::new("tab-1"), spawn_test_provider(&worktree));
        insert_extra_tab(&mut app, &session_id, "tab-2");
        app.engine
            .providers
            .insert(TabId::new("tab-2"), spawn_test_provider(&worktree));
        app.set_focused_tab(&session_id, "tab-1");
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Agent;

        app.prompt = PromptState::ConfirmCloseTab {
            attached: Vec::new(),
            session_id: session_id.clone(),
            tab_id: "tab-1".to_string(),
            provider_label: "Codex".to_string(),
            promoted_label: None,
            focus: ConfirmFocus::Confirm,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .expect("handle close");

        let in_flight_before =
            app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    "tab-2",
                )));
        assert!(!in_flight_before, "tab-2 already has a live provider");

        // Ctrl-g in the non-interactive Center pane should enter interactive
        // mode on the live sibling, not relaunch it.
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL))
            .unwrap();

        assert_eq!(app.input_target, InputTarget::Agent);
        assert_eq!(app.fullscreen_overlay, FullscreenOverlay::Agent);
        assert!(
            !app.engine
                .is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                    "tab-2"
                ))),
            "no new launch should have been dispatched for the live sibling"
        );
    }

    /// The close gesture on an EXTRA tab opens the destructive confirmation,
    /// focused on Cancel.
    #[test]
    fn close_gesture_on_an_extra_tab_still_confirms() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let tab_id = "tab-1".to_string();
        insert_extra_tab(&mut app, &session_id, &tab_id);
        app.selected_left = app
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(_)))
            .expect("a session row");
        app.set_focused_tab(&session_id, &tab_id);

        app.close_focused_tab_prompt();

        assert!(matches!(
            &app.prompt,
            PromptState::ConfirmCloseTab { tab_id: t, focus, .. }
                if t == "tab-1" && matches!(focus, ConfirmFocus::Cancel)
        ));
    }

    #[test]
    fn kill_running_lists_live_extra_tab_and_keeps_its_row() {
        let mut app = test_app(default_bindings());
        let session_id = app.engine.sessions[0].id.clone();
        let worktree = std::path::PathBuf::from(
            &app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        let tab_id = "tab-1".to_string();
        insert_extra_tab(&mut app, &session_id, &tab_id);
        app.engine
            .providers
            .insert(TabId::new(tab_id.clone()), spawn_test_provider(&worktree));

        let snapshot = app.running_runtime_snapshot();
        assert!(
            snapshot
                .iter()
                .any(|r| r.id == RuntimeTargetId::Tab(tab_id.clone())),
            "a live extra tab should be a killable runtime"
        );

        let (agents, _terminals, _already_gone) =
            app.kill_runtime_targets(&[RuntimeTargetId::Tab(tab_id.clone())]);
        assert_eq!(agents, 1, "killing the extra tab counts as an agent kill");
        assert!(
            !app.engine.providers.contains_key(TabIdRef::new(&tab_id)),
            "killing an extra tab stops its process"
        );
        assert!(
            app.engine.agent_tabs.contains_key(TabIdRef::new(&tab_id)),
            "killing an extra tab keeps its row (it becomes dormant)"
        );
    }

    #[test]
    fn name_new_agent_printable_does_not_edit_field_while_checkbox_focused() {
        // A focused checkbox draws no caret, so a keystroke there must not
        // silently append to the (unfocused) name field.
        for focus in [
            NameNewAgentFocus::RandomizedNameCheckbox,
            NameNewAgentFocus::CopyChangesCheckbox,
        ] {
            let mut app = test_app(default_bindings());
            app.prompt = name_new_agent_prompt_with_focus(&app, focus);

            app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
                .unwrap();

            match &app.prompt {
                PromptState::NameNewAgent {
                    input,
                    focus: current,
                    ..
                } => {
                    assert_eq!(input.text, "agent", "printable must not edit the field");
                    assert_eq!(*current, focus, "printable must not move focus");
                }
                other => panic!("expected NameNewAgent, got {other:?}"),
            }
        }
    }

    #[test]
    fn name_new_agent_printable_types_while_input_focused() {
        let mut app = test_app(default_bindings());
        app.prompt = name_new_agent_prompt_with_focus(&app, NameNewAgentFocus::Input);

        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, .. } => assert_eq!(input.text, "agenty"),
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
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

    #[test]
    fn a_create_the_engine_refuses_as_already_running_keeps_the_question_of_the_one_running() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let request = |name: &str| CreateAgentRequest::PullRequest {
            project: project.clone(),
            host: "github.com".to_string(),
            owner_repo: "octo/hello".to_string(),
            number: 42,
            title: "Fix".to_string(),
            state: "OPEN".to_string(),
            head_branch: "pr-head".to_string(),
            custom_name: Some(name.to_string()),
            use_existing_branch: false,
            review_copy: ReviewCopyConsent::default(),
            ask_id: None,
            agents: Vec::new(),
            cloned: None,
        };
        app.dispatch_create_agent_request(request("first"), "Creating first".to_string())
            .unwrap();
        let (key, _) = app.pull_request_create.clone().expect("the first is armed");

        // The engine allows one create at a time and refuses this one.
        app.dispatch_create_agent_request(request("second"), "Creating second".to_string())
            .unwrap();
        let Some((still, CreateAgentRequest::PullRequest { custom_name, .. })) =
            &app.pull_request_create
        else {
            panic!(
                "the first create's question was lost: {:?}",
                app.pull_request_create
            );
        };
        assert_eq!(*still, key);
        assert_eq!(custom_name.as_deref(), Some("first"));
    }

    #[test]
    fn name_new_agent_space_toggles_focused_checkbox_and_types_in_the_field() {
        let mut app = test_app(default_bindings());
        app.prompt = name_new_agent_prompt_with_focus(&app, NameNewAgentFocus::CopyChangesCheckbox);

        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent {
                input,
                copy_changes,
                ..
            } => {
                assert!(*copy_changes, "Space should toggle the focused checkbox");
                assert_eq!(input.text, "agent", "Space must not reach the field");
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }

        app.prompt = name_new_agent_prompt_with_focus(&app, NameNewAgentFocus::Input);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
            .unwrap();

        match &app.prompt {
            PromptState::NameNewAgent { input, .. } => {
                assert_eq!(
                    input.text, "agent ",
                    "Space should type when the field owns focus"
                );
            }
            other => panic!("expected NameNewAgent, got {other:?}"),
        }
    }

    #[test]
    fn name_new_agent_movement_keys_navigate_while_a_checkbox_has_focus() {
        // With both checkboxes present the walk is
        // Input → Randomized → Copy → Input, and its mirror backwards. None of
        // these keys may edit the field or change a checkbox value.
        let cases = [
            (
                KeyCode::Char('l'),
                NameNewAgentFocus::RandomizedNameCheckbox,
                NameNewAgentFocus::CopyChangesCheckbox,
            ),
            (
                KeyCode::Right,
                NameNewAgentFocus::RandomizedNameCheckbox,
                NameNewAgentFocus::CopyChangesCheckbox,
            ),
            (
                KeyCode::Char('h'),
                NameNewAgentFocus::CopyChangesCheckbox,
                NameNewAgentFocus::RandomizedNameCheckbox,
            ),
            (
                KeyCode::Left,
                NameNewAgentFocus::CopyChangesCheckbox,
                NameNewAgentFocus::RandomizedNameCheckbox,
            ),
        ];

        for (code, from, expected) in cases {
            let mut app = test_app(default_bindings());
            app.prompt = name_new_agent_prompt_with_focus(&app, from);

            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                .unwrap();

            match &app.prompt {
                PromptState::NameNewAgent {
                    input,
                    focus,
                    randomize_name,
                    copy_changes,
                    ..
                } => {
                    assert_eq!(*focus, expected, "{code:?} from {from:?} should navigate");
                    assert!(!*randomize_name, "{code:?} must not change a value");
                    assert!(!*copy_changes, "{code:?} must not change a value");
                    assert_eq!(input.text, "agent", "{code:?} must not edit the field");
                }
                other => panic!("expected NameNewAgent, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_pr_modal_opens_with_no_project_and_asks_for_none() {
        let mut app = test_app(default_bindings());
        // The command is gated on gh being usable; that gate has its own tests.
        // What is being checked here is what opens once it passes.
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        app.open_new_agent_from_pr_prompt();
        match &app.prompt {
            PromptState::PullRequestInput { project, focus, .. } => {
                assert!(
                    project.is_none(),
                    "the global command must not bake a project into the modal"
                );
                assert_eq!(*focus, crate::app::PullRequestInputFocus::Input);
            }
            other => panic!("expected the PR modal, got {other:?}"),
        }
    }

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

    #[test]
    fn one_matching_project_goes_straight_to_the_lookup() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(resolved(vec![project.clone()])),
            None,
            None,
        );
        assert!(
            matches!(app.prompt, PromptState::None),
            "one match proceeds with no further question, got {:?}",
            app.prompt
        );
        // The prompt going away proves nothing on its own: a cancel does that
        // too. What matters is that the lookup was handed THIS project and the
        // reference the user actually typed.
        assert_eq!(
            app.dispatched_pr_lookups,
            vec![(project.id, "acme/widget#7".to_string())]
        );
    }

    #[test]
    fn a_resolution_that_failed_says_so_rather_than_reporting_no_project() {
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Err("worker panicked: boom".to_string()),
            None,
            None,
        );

        let status = app.status.text();
        assert!(
            status.contains("could not work out"),
            "a worker that fell over must be reported as a failure: {status}"
        );
        assert!(
            !status.contains("No project"),
            "dux never found out whether a project has it, so it must not say none does: {status}"
        );
        assert_eq!(app.dispatched_pr_lookups, Vec::<(String, String)>::new());
    }

    #[test]
    fn an_incomplete_answer_does_not_claim_there_is_no_checkout() {
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(dux_core::pr_reference::ReferenceResolution {
                matches: Vec::new(),
                uninspected: vec![dux_core::pr_reference::UninspectedProject {
                    name: "mirror".to_string(),
                    reason: dux_core::pr_reference::Uninspectable::HostNotAllowed,
                }],
            }),
            None,
            None,
        );

        let status = app.status.text();
        assert!(
            status.contains("could not check every project"),
            "the one project that mattered may be exactly the one dux could not read: {status}"
        );
        assert!(
            status.contains("host dux may not ask about"),
            "and it must say why: {status}"
        );
        let lowered = status.to_ascii_lowercase();
        assert!(
            !lowered.contains("clone") && !lowered.contains("download"),
            "{status}"
        );
    }

    #[test]
    fn several_matching_projects_ask_which_one() {
        let mut app = test_app(default_bindings());
        let first = app.engine.projects[0].clone();
        let mut second = first.clone();
        second.id = "second".to_string();
        second.name = "widget-review".to_string();
        app.engine.projects.push(second.clone());

        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(resolved(vec![first.clone(), second.clone()])),
            None,
            None,
        );

        match &app.prompt {
            PromptState::PickProject {
                intent, entries, ..
            } => {
                assert_eq!(*intent, ProjectChooserIntent::FromPrReference);
                assert_eq!(
                    entries.len(),
                    2,
                    "only the two checkouts of that repository are worth showing"
                );
            }
            other => panic!("expected the project chooser, got {other:?}"),
        }
        assert!(app.status.text().contains("acme/widget"));
        assert_eq!(app.pending_pr_reference.as_deref(), Some("acme/widget#7"));
    }

    #[test]
    fn no_matching_project_offers_the_clone_and_keeps_the_picker_for_when_it_cannot() {
        // No offer is possible (no number, a host dux may not ask): the
        // message names the repository and the picker opens.
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "https://github.com/acme/unknown/pull/3".to_string(),
            "github.com/acme/unknown",
            Ok(resolved(Vec::new())),
            None,
            None,
        );
        assert_eq!(
            app.status.text(),
            "No project in dux is a checkout of github.com/acme/unknown. Choose a project that \
             already has it, or add one from a directory on disk."
        );
        assert!(
            matches!(
                app.prompt,
                PromptState::PickProject {
                    intent: ProjectChooserIntent::FromPrReference,
                    ..
                }
            ),
            "the picker is offered so the user can point at a checkout they have, got {:?}",
            app.prompt
        );

        // An offer was possible but the lookup failed: the same message with
        // the lookup's own sentence, and the picker.
        let mut app = test_app(default_bindings());
        app.apply_pull_request_reference_resolution(
            "https://github.com/acme/unknown/pull/3".to_string(),
            "github.com/acme/unknown",
            Ok(resolved(Vec::new())),
            None,
            Some("Failed to resolve PR #3 from acme/unknown: not found".to_string()),
        );
        assert_eq!(
            app.status.text(),
            "No project in dux is a checkout of github.com/acme/unknown. Choose a project that \
             already has it, or add one from a directory on disk. dux could not look the pull \
             request up to offer a clone: Failed to resolve PR #3 from acme/unknown: not found"
        );
        assert!(matches!(
            app.prompt,
            PromptState::PickProject {
                intent: ProjectChooserIntent::FromPrReference,
                ..
            }
        ));

        // An offer: the form opens in place of the message and the picker,
        // with projects and with none.
        let start = tempdir().expect("start folder");
        let mut app = app_with_start_folder(start.path());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        let form = pr_form(&app);
        assert_eq!(
            form.body().plain(),
            "github.com/acme/widget isn't a dux project yet. dux will clone it, add it as a \
             project, and create the agent from pull request #3."
        );
        assert!(form.has_projects);

        let mut app = app_with_start_folder(start.path());
        app.engine.projects.clear();
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        assert!(!pr_form(&app).has_projects);

        // Some projects could not be checked: the incomplete wording.
        let mut app = app_with_start_folder(start.path());
        app.apply_pull_request_reference_resolution(
            PR_REFERENCE.to_string(),
            "github.com/acme/widget",
            Ok(dux_core::pr_reference::ReferenceResolution {
                matches: Vec::new(),
                uninspected: vec![dux_core::pr_reference::UninspectedProject {
                    name: "stale".to_string(),
                    reason: dux_core::pr_reference::Uninspectable::AddressUnreadable,
                }],
            }),
            Some(pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            )),
            None,
        );
        assert_eq!(
            pr_form(&app).body().plain(),
            "dux could not find a checked project for github.com/acme/widget. dux could not \
             check every project (1 has an address dux could not read), so one of them may \
             already be a checkout of it. dux will clone it, add it as a project, and create \
             the agent from pull request #3."
        );
    }

    #[test]
    fn picking_a_project_after_resolution_completes_the_reference_already_typed() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.apply_pull_request_reference_resolution(
            "acme/widget#7".to_string(),
            "acme/widget",
            Ok(resolved(Vec::new())),
            None,
            None,
        );
        assert_eq!(app.pending_pr_reference.as_deref(), Some("acme/widget#7"));

        app.confirm_project_chooser_selection().expect("pick");
        assert_eq!(
            app.pending_pr_reference, None,
            "the reference is consumed by the pick rather than left to be inherited"
        );
        assert!(matches!(app.prompt, PromptState::None));
        // The pick has to COMPLETE the reference: the project the user chose,
        // and the text they typed, handed to the lookup together.
        assert_eq!(
            app.dispatched_pr_lookups,
            vec![(project.id.clone(), "acme/widget#7".to_string())]
        );

        // From the clone offer's form the picker is one stop away and keeps the
        // reference the user typed.
        let start = tempdir().expect("start folder");
        app.engine.config.defaults.start_directory = Some(start.path().display().to_string());
        open_pr_clone_form(
            &mut app,
            pr_offer(
                "fix-docs",
                dux_core::status_text::ReviewCopyOutlook::NotNeeded,
            ),
        );
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Tab);
        assert_eq!(
            clone_prompt_fields(&app).3,
            CloneProjectFocus::ChooseExisting
        );
        tap(&mut app, KeyCode::Enter);
        assert!(matches!(
            app.prompt,
            PromptState::PickProject {
                intent: ProjectChooserIntent::FromPrReference,
                ..
            }
        ));
        assert_eq!(app.pending_pr_reference.as_deref(), Some(PR_REFERENCE));
        app.confirm_project_chooser_selection().expect("pick");
        assert_eq!(
            app.dispatched_pr_lookups.last(),
            Some(&(project.id, PR_REFERENCE.to_string()))
        );
    }

    #[test]
    fn the_current_resolution_is_the_one_that_acts() {
        // The mirror image of the test above: the guard must not be so strict
        // that the answer the user IS waiting for is thrown away too. The
        // generation is stamped by hand rather than by a real submit, because a
        // real submit also spawns the real worker, whose own reply would race
        // this one down the same channel.
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.pending_pr_reference_op = Some("generation-1".to_string());

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestReferenceResolved {
                raw_input: "acme/widget#1".to_string(),
                repository: "acme/widget".to_string(),
                result: Ok(resolved(vec![project.clone()])),
                offer: None,
                clone_unavailable: None,
                status_op_id: Some("generation-1".to_string()),
            })
            .expect("queue the reply");
        app.drain_events();

        assert_eq!(
            app.dispatched_pr_lookups,
            vec![(project.id, "acme/widget#1".to_string())]
        );
        assert!(
            app.pending_pr_reference_op.is_none(),
            "and the generation is spent, so a duplicate reply cannot act twice"
        );
    }

    #[test]
    fn a_reply_carrying_no_generation_at_all_acts_on_nothing() {
        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        app.pending_pr_reference_op = None;

        app.engine
            .worker_tx
            .send(WorkerEvent::PullRequestReferenceResolved {
                raw_input: "acme/widget#1".to_string(),
                repository: "acme/widget".to_string(),
                result: Ok(resolved(vec![project])),
                offer: None,
                clone_unavailable: None,
                status_op_id: None,
            })
            .expect("queue the reply");
        app.drain_events();

        assert!(
            app.dispatched_pr_lookups.is_empty(),
            "an unstamped reply matches no generation, so it matches nothing"
        );
    }

    #[test]
    fn mouse_click_rename_input_lands_on_the_character_under_the_cursor() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        let sid = app.engine.sessions[0].id.clone();
        app.prompt = PromptState::RenameSession {
            session_id: sid,
            input: TextInput::with_text("abcdef".to_string()),
            rename_branch: false,
            focus: RenameSessionFocus::Input,
            branch_named: true,
            open_pr: None,
            pushed: false,
        };
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let OverlayMouseLayout::RenameSession { input, .. } = app.overlay_layout.active else {
            panic!("rename modal must publish its input rect");
        };

        // The field renders one leading space, so 'c' is drawn at inner.x + 1 + 2.
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            input.x + 1 + 2,
            input.y,
        ));

        match &app.prompt {
            PromptState::RenameSession { input, .. } => assert_eq!(input.cursor, 2),
            other => panic!("expected rename prompt, got {other:?}"),
        }
    }

    #[test]
    fn mouse_click_name_new_agent_input_lands_on_the_character_under_the_cursor() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input: TextInput::with_text("abcdef".to_string()),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let OverlayMouseLayout::NameNewAgent { input, .. } = app.overlay_layout.active else {
            panic!("new-agent modal must publish its input rect");
        };

        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            input.x + 1 + 2,
            input.y,
        ));

        match &app.prompt {
            PromptState::NameNewAgent { input, .. } => assert_eq!(input.cursor, 2),
            other => panic!("expected name-new-agent prompt, got {other:?}"),
        }
    }

    // ── Pickers confirm by picking, not by a button ─────────────────────────

    /// Every click inside a provider picker must resolve to a row or to
    /// nothing. Walking every cell of the modal's frame, rather than the rects
    /// of former buttons, fails the test when a button is added anywhere.
    #[test]
    fn nothing_inside_a_provider_picker_is_a_button() {
        use super::super::modal::layout_publishes_confirm_button;

        let mut app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let cases: Vec<(&str, PromptState)> = vec![
            (
                "ChangeAgentProvider",
                PromptState::ChangeAgentProvider(agent_provider_prompt()),
            ),
            (
                "ChangeDefaultProvider",
                PromptState::ChangeDefaultProvider(default_provider_prompt()),
            ),
            (
                "ChangeProjectDefaultProvider",
                PromptState::ChangeProjectDefaultProvider(project_default_provider_prompt(
                    project.id.clone(),
                    project.name.clone(),
                )),
            ),
        ];
        for (name, prompt) in cases {
            app.prompt = prompt;
            render_once(&mut app);
            assert!(
                !layout_publishes_confirm_button(&app.overlay_layout.active),
                "{name}: a picker confirms by picking and must publish no commit button"
            );
            let frame = app
                .overlay_layout
                .frame
                .get()
                .expect("the modal must claim a frame rect");
            for row in frame.y..frame.y + frame.height {
                for column in frame.x..frame.x + frame.width {
                    if let Some(target) = app.prompt_mouse_target(column, row) {
                        assert!(
                            ButtonPressedTarget::from_prompt_target(target).is_none(),
                            "{name}: ({column},{row}) hit-tests to the button target {target:?}"
                        );
                    }
                }
            }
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

    fn pick_project_state(app: &App) -> (bool, String, usize, usize) {
        let PromptState::PickProject { entries, list, .. } = &app.prompt else {
            panic!("expected the project chooser, got {:?}", app.prompt);
        };
        (
            list.searching,
            list.filter.text.clone(),
            list.selected,
            list.visible_indices(entries, pick_project_matches).len(),
        )
    }

    #[test]
    fn pick_project_search_moves_picks_and_escapes_in_one_press() {
        let mut app = pick_project_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        let (searching, filter, selected, visible) = pick_project_state(&app);
        assert!(searching && filter == "beta" && selected == 0);
        assert_eq!(visible, 2, "the query must actually narrow the list");

        // The movement keys walk the FILTERED results while search is on.
        tap(&mut app, KeyCode::Down);
        let (_, _, selected, _) = pick_project_state(&app);
        assert_eq!(selected, 1, "Down must move through the filtered results");
        tap(&mut app, KeyCode::Up);
        let (_, _, selected, _) = pick_project_state(&app);
        assert_eq!(selected, 0, "Up must move through the filtered results");

        // One close key leaves search AND clears the query, in the same press,
        // and the modal stays open showing everything.
        tap(&mut app, KeyCode::Esc);
        let (searching, filter, _, visible) = pick_project_state(&app);
        assert!(!searching, "the first close key leaves search mode");
        assert!(filter.is_empty(), "and clears the query in the same press");
        assert_eq!(visible, 3, "so every row is visible again");

        // The second one closes.
        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn pick_project_confirm_picks_the_highlighted_row_while_searching() {
        let mut app = pick_project_app();
        begin_search(&mut app);
        type_text(&mut app, "beta");
        tap(&mut app, KeyCode::Down);
        tap(&mut app, KeyCode::Enter);
        assert!(
            !matches!(app.prompt, PromptState::PickProject { .. }),
            "the confirm key must pick the highlighted row, not merely end search"
        );
    }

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

    /// The palette and the macro bar are the deliberate exception: their search
    /// cannot be turned off, because the input is the modal itself and there is
    /// nothing underneath it to return to, so one close key closes them.
    #[test]
    fn the_palette_and_the_macro_bar_still_close_on_one_press() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::Command {
            input: TextInput::with_text("chan".to_string()),
            selected: 0,
        };
        tap(&mut app, KeyCode::Esc);
        assert!(
            matches!(app.prompt, PromptState::None),
            "one close key closes the palette even with a query typed"
        );

        let mut app = test_app(default_bindings());
        app.macro_bar = Some(MacroBarState {
            input: TextInput::with_text("gr".to_string()),
            selected: 0,
            previous_input_target: InputTarget::None,
        });
        tap(&mut app, KeyCode::Esc);
        assert!(
            app.macro_bar.is_none(),
            "one close key closes the macro bar even with a query typed"
        );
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

    #[test]
    fn clearing_the_macro_body_follows_its_binding_while_engaged() {
        let bindings = bindings_with_overrides(&[(Action::ClearTextField, &["ctrl-u"])]);
        let mut app = test_app(bindings);
        app.prompt = PromptState::EditMacros {
            entries: Vec::new(),
            selected: 0,
            editing: Some(MacroEditState {
                id: None,
                name_input: TextInput::new(),
                text_input: TextInput::with_text("hello".to_string()).with_multiline(8),
                surface: crate::config::MacroSurface::Both,
                focus: MacroEditFocus::Text,
            }),
            pending_delete: None,
        };
        app.input_target = InputTarget::MacroText;
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .expect("handle rebound clear");
        let PromptState::EditMacros {
            editing: Some(ref state),
            ..
        } = app.prompt
        else {
            panic!("prompt changed");
        };
        assert!(
            state.text_input.text.is_empty(),
            "the rebound clear key must empty the macro body, got {:?}",
            state.text_input.text
        );
    }

    // ══════════════════════════════════════════════════════════════════════
    // `ClearTextField` is advertised in the help overlay as "Empty the focused
    // full-text field", scoped `[Dialog, CommitInput]`: the key empties the
    // full-text field when that field has focus, engaged or not, and does
    // nothing from any other focus stop.
    // ══════════════════════════════════════════════════════════════════════

    /// A macro-editor fixture with a filled name and body, focused where asked.
    fn macro_editor_with_focus(focus: MacroEditFocus) -> App {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "body".to_string(),
                crate::config::MacroSurface::Both,
            )],
            selected: 0,
            editing: Some(MacroEditState {
                id: Some("greet".to_string()),
                name_input: TextInput::with_text("greet".to_string()),
                text_input: TextInput::with_text("body".to_string()).with_multiline(8),
                surface: crate::config::MacroSurface::Both,
                focus,
            }),
            pending_delete: None,
        };
        app
    }

    fn macro_editor_body(app: &App) -> String {
        match &app.prompt {
            PromptState::EditMacros {
                editing: Some(state),
                ..
            } => state.text_input.text.clone(),
            other => panic!("expected the macro editor, got {other:?}"),
        }
    }

    #[test]
    fn clear_text_field_empties_the_unengaged_macro_body() {
        let mut app = macro_editor_with_focus(MacroEditFocus::Text);
        assert_eq!(app.input_target, InputTarget::None, "not engaged");

        let clear = clear_text_field_key(&app);
        app.handle_key(clear).expect("clear");

        assert_eq!(
            macro_editor_body(&app),
            "",
            "focus is on the body, so the advertised key must empty it whether \
             or not it is engaged"
        );
        assert_eq!(
            app.input_target,
            InputTarget::None,
            "clearing an unengaged body must not engage it"
        );
    }

    #[test]
    fn clear_text_field_leaves_the_macro_body_alone_from_another_focus_stop() {
        for focus in [
            MacroEditFocus::Name,
            MacroEditFocus::Surface,
            MacroEditFocus::Cancel,
            MacroEditFocus::Save,
        ] {
            let mut app = macro_editor_with_focus(focus);
            let clear = clear_text_field_key(&app);
            app.handle_key(clear).expect("clear");

            assert_eq!(
                macro_editor_body(&app),
                "body",
                "{focus:?}: the body does not have focus, so it must not be emptied"
            );
            assert!(
                matches!(
                    app.prompt,
                    PromptState::EditMacros {
                        editing: Some(_),
                        ..
                    }
                ),
                "{focus:?}: the key must not close anything"
            );
        }
    }

    #[test]
    fn clear_text_field_in_a_configure_modal_only_answers_the_focused_body() {
        for which in CONFIGURE_MODALS {
            // Focused body: cleared.
            let mut app = test_app(default_bindings());
            let project_id = app.engine.projects[0].id.clone();
            app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
            let clear = clear_text_field_key(&app);
            app.handle_key(clear).expect("clear");
            assert_eq!(
                configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                Some(""),
                "{which}: the focused body answers the advertised key"
            );

            // Focus on a button: untouched, the same rule the macro editor
            // follows.
            for focus in [ConfigureFieldFocus::Cancel, ConfigureFieldFocus::Save] {
                let mut app = test_app(default_bindings());
                let project_id = app.engine.projects[0].id.clone();
                app.prompt = configure_prompt(which, &project_id, CONFIGURE_BODY);
                app.focus_configure_control(focus);
                let clear = clear_text_field_key(&app);
                app.handle_key(clear).expect("clear");
                assert_eq!(
                    configure_project_text_input(&app.prompt).map(|field| field.text.as_str()),
                    Some(CONFIGURE_BODY),
                    "{which}: {focus:?} is not the body, so nothing is emptied"
                );
            }
        }
    }

    // ══════════════════════════════════════════════════════════════════════
    // The resource monitor's footer is built from
    // `label_for(Action::CloseOverlay)`, so its handler resolves the close key
    // through the binding rather than matching a literal `KeyCode::Esc`.
    // ══════════════════════════════════════════════════════════════════════

    fn resource_monitor_prompt() -> PromptState {
        PromptState::ResourceMonitor {
            rows: Vec::new(),
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        }
    }

    /// No action fires on a key release (crokey drops the kind, so it would
    /// fire twice), a repeat counts as a press, and the input debugger still
    /// sees the release for what it is.
    #[test]
    fn a_release_fires_nothing_a_repeat_acts_and_the_debugger_records_a_release() {
        let mut app = test_app(default_bindings());
        send_key_event(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Release,
        );
        assert!(
            matches!(app.prompt, PromptState::None),
            "a release opens nothing"
        );

        send_key_event(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        );
        let before = palette_selection(&app);
        send_key_event(
            &mut app,
            KeyCode::Down,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        );
        assert_eq!(
            palette_selection(&app),
            before + 1,
            "a held key's repeat moves on"
        );

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::DebugInput {
            lines: Vec::new(),
            scroll_offset: 0,
        };
        send_key_event(
            &mut app,
            KeyCode::Char('x'),
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Release,
        );
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 2, "the debugger records the release: {rows:#?}");
        assert!(rows[0].contains("release"), "{rows:#?}");
    }

    /// With extended keys, Ctrl-`[` is Esc wherever dux handles keys, as a
    /// classic terminal sends it: it closes a dialog the way Esc does.
    #[test]
    fn ctrl_left_bracket_closes_a_dialog_the_way_esc_does() {
        let mut app = test_app(default_bindings());
        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        send_key_event(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        );
        assert!(matches!(app.prompt, PromptState::Command { .. }));
        send_key_event(
            &mut app,
            KeyCode::Char('['),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        );
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// The debugger reads the terminal's raw bytes itself, with no agent
    /// selected: each key shows its label, its kind and its bytes, a key that
    /// reaches it already decoded shows with its bytes not seen, and only an
    /// unmodified Escape closes it.
    #[test]
    fn debug_input_records_a_key_then_escape_closes_it() {
        let mut app = test_app(default_bindings());
        app.selected_left = 0;
        assert!(app.selected_session().is_none());
        open_input_debugger(&mut app);

        assert!(
            !app.handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new(
                KeyCode::Char('x'),
                KeyModifiers::NONE,
            )))
        );
        assert!(!app.record_debug_input_bytes(b"\x1b[108;6u"));
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 4, "two entries of two rows each: {rows:#?}");
        assert!(rows[0].contains(" x "), "{rows:#?}");
        assert!(rows[1].contains("(bytes not seen)"), "{rows:#?}");
        assert!(rows[2].contains("Ctrl-Shift-l"), "{rows:#?}");
        assert!(rows[2].contains("press"), "{rows:#?}");
        assert!(rows[3].contains("1b 5b 31 30 38 3b 36 75"), "{rows:#?}");
        assert!(rows[3].contains("^[[108;6u"), "{rows:#?}");

        // tmux's xterm format: dux cannot read it, and says what fixes it.
        app.record_debug_input_bytes(b"\x1b[27;2;13~");
        let rows = debugger_rows(&app);
        assert!(rows[4].contains("dux cannot read this key"), "{rows:#?}");
        assert!(
            rows[4].contains("set -s extended-keys-format csi-u"),
            "{rows:#?}"
        );
        assert!(
            rows[5].contains("1b 5b 32 37 3b 32 3b 31 33 7e"),
            "{rows:#?}"
        );

        // A modified Escape is a key to inspect, raw or structured.
        app.record_debug_input_bytes(b"\x1b[27;5u");
        app.handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::CONTROL,
        )));
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 10, "{rows:#?}");
        assert!(
            rows[6].contains("Ctrl-Esc") && rows[8].contains("Ctrl-Esc"),
            "{rows:#?}"
        );

        // A device report is a reply to dux's own query, not a key; a focus
        // report is logged and applied; a paste is counted, raw or structured.
        app.record_debug_input_bytes(b"\x1b[?62;22c\x1b[?1u");
        assert_eq!(debugger_rows(&app).len(), 10);
        app.record_debug_input_bytes(b"\x1b[O");
        assert!(
            !app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO),
            "the focus report reached the focus state"
        );
        app.record_debug_input_bytes(b"\x1b[200~hello world!\x1b[201~");
        app.handle_terminal_event(crossterm::event::Event::Paste("pasted".to_string()));
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 13, "{rows:#?}");
        assert!(rows[10].contains("Focus lost"), "{rows:#?}");
        assert!(
            rows[11].contains("Paste") && rows[11].contains("12 bytes"),
            "{rows:#?}"
        );
        assert!(
            rows[12].contains("Paste") && rows[12].contains("6 bytes"),
            "{rows:#?}"
        );

        // A lone Escape waits out the ambiguity, then closes.
        app.record_debug_input_bytes(b"\x1b");
        assert!(
            app.input_debugger_open(),
            "a lone Escape waits for the timeout"
        );
        app.record_debug_input_bytes(b"");
        assert!(matches!(app.prompt, PromptState::None));

        open_input_debugger(&mut app);
        app.record_debug_input_bytes(b"\x1b[27u");
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn the_resource_monitor_closes_on_the_key_its_footer_names() {
        let mut app = test_app(bindings_with_overrides(&[(
            Action::CloseOverlay,
            &["ctrl-q"],
        )]));
        app.prompt = resource_monitor_prompt();
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .expect("handle rebound close");
        assert!(
            matches!(app.prompt, PromptState::None),
            "the resource monitor must honour the close key it advertises"
        );
    }

    /// Esc stays wired as well, unconditionally: a broken or hostile rebind
    /// must never be able to trap the user inside a full-screen report.
    #[test]
    fn the_resource_monitor_keeps_escape_as_a_hardcoded_way_out() {
        let mut app = test_app(bindings_with_overrides(&[(
            Action::CloseOverlay,
            &["ctrl-q"],
        )]));
        app.prompt = resource_monitor_prompt();
        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    // ══════════════════════════════════════════════════════════════════════
    // The three provider pickers are ONE handler
    //
    // This pins that the three answer the same key vocabulary identically, so
    // an edit cannot land on two of the three.
    // ══════════════════════════════════════════════════════════════════════

    // ══════════════════════════════════════════════════════════════════════
    // Every two-button confirmation reports its focus with the shared
    // `ConfirmFocus` type: a `bool` cannot say which control has focus, and
    // `false` at a call site reads as a checkbox that is off.
    // ══════════════════════════════════════════════════════════════════════

    /// The two-button confirmations, each named by the way the app opens it.
    /// Every entry drives a real construction site; none writes a `focus:`
    /// literal.
    const TWO_BUTTON_CONFIRMATIONS: [&str; 9] = [
        "ConfirmDeleteTerminal",
        "ConfirmCloseTab",
        "ConfirmQuit",
        "ConfirmDiscardFile",
        "ConfirmCreateInitialCommit",
        "ConfirmInitRepo",
        "ConfirmUseExistingBranch",
        "ConfirmKillRunning",
        "PendingMacroDelete",
    ];

    /// Spawn a throwaway long-lived PTY, the way the kill-running tests do.
    fn spawn_idle_pty(worktree: &std::path::Path) -> PtyClient {
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        PtyClient::spawn("/bin/sh", &args, worktree, 24, 80, 1_000).expect("spawn pty")
    }

    /// A git repository with no commits yet, so `add_project` takes the
    /// initial-commit rung. The app holds the directory's guard, so it is
    /// removed when the app drops.
    fn scratch_unborn_repo(app: &mut App) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        app.test_scratch_dirs.push(dir);
        run_git(&path, &["init", "-b", "main"]);
        run_git(&path, &["config", "user.name", "test"]);
        run_git(&path, &["config", "user.email", "t@t"]);
        path.to_string_lossy().to_string()
    }

    /// A plain directory that is not a repository at all, held by the app the
    /// same way.
    fn scratch_plain_dir(app: &mut App) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        app.test_scratch_dirs.push(dir);
        path.to_string_lossy().to_string()
    }

    /// Open one confirmation through the production path that opens it.
    ///
    /// This is the load-bearing half of the test below: building each
    /// `PromptState` inline with `focus: ConfirmFocus::Cancel` and asserting
    /// the focus was `Cancel` would read back the literal just written, so
    /// flipping the REAL `begin_quit` site to `ConfirmFocus::Confirm` (Enter on
    /// the quit dialog would then kill every running agent) would leave the
    /// suite green.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per confirmation, each opening it through its production path"
    )]
    fn open_two_button_confirmation(which: &str) -> App {
        let mut app = test_app(default_bindings());
        match which {
            "ConfirmDeleteTerminal" => {
                app.show_companion_terminal();
                app.confirm_close_focused_terminal();
            }
            "ConfirmCloseTab" => {
                // Only an EXTRA tab reaches this confirmation; the first tab
                // raises the un-closable warning instead.
                let session_id = app.engine.sessions[0].id.clone();
                insert_extra_tab(&mut app, &session_id, "tab-1");
                app.selected_left = app
                    .left_items()
                    .iter()
                    .position(|item| matches!(item, LeftItem::Session(_)))
                    .expect("a session row");
                app.set_focused_tab(&session_id, "tab-1");
                app.close_focused_tab_prompt();
            }
            "ConfirmQuit" => {
                let worktree = PathBuf::from(
                    &app.engine.sessions[0]
                        .managed_worktree()
                        .expect("managed test session"),
                );
                let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
                app.engine
                    .providers
                    .insert(TabId::new(slot_tab.clone()), spawn_idle_pty(&worktree));
                assert!(
                    !app.begin_quit(),
                    "a running agent must ask before quitting"
                );
            }
            "ConfirmDiscardFile" => {
                app.engine.unstaged_files = vec![changed_file("a.txt", "M", 1, 0)];
                app.right_section = RightSection::Unstaged;
                app.files_index = 0;
                app.confirm_discard_selected_file();
            }
            "ConfirmCreateInitialCommit" => {
                let repo = scratch_unborn_repo(&mut app);
                app.add_project(&repo, "Fresh".to_string());
                crate::app::test_support::finish_ui_jobs(&mut app);
            }
            "ConfirmInitRepo" => {
                let dir = scratch_plain_dir(&mut app);
                // The answer reaches only the browser that asked.
                app.open_project_browser();
                app.add_project_from_browser_path(&dir);
                crate::app::test_support::finish_ui_jobs(&mut app);
            }
            "ConfirmUseExistingBranch" => {
                let project = app.engine.projects[0].clone();
                app.prompt = PromptState::NameNewAgent {
                    request: CreateAgentRequest::NewProject {
                        project,
                        custom_name: None,
                        use_existing_branch: false,
                        pull_before_create: false,
                        copy_uncommitted_changes: false,
                        cloned: None,
                    },
                    // `main` already exists in the test repo, so the preflight
                    // takes the existing-branch rung.
                    input: TextInput::with_text("main".to_string()),
                    randomize_name: false,
                    randomized_name: None,
                    copy_changes: false,
                    review_copy: None,
                    focus: NameNewAgentFocus::Input,
                };
                tap(&mut app, KeyCode::Enter);
                crate::app::test_support::finish_ui_jobs(&mut app);
            }
            "ConfirmKillRunning" => {
                let worktree = PathBuf::from(
                    &app.engine.sessions[0]
                        .managed_worktree()
                        .expect("managed test session"),
                );
                let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
                app.engine
                    .providers
                    .insert(TabId::new(slot_tab.clone()), spawn_idle_pty(&worktree));
                app.open_kill_running();
                app.open_confirm_kill_running_action(KillRunningAction::Hovered);
            }
            "PendingMacroDelete" => {
                app.engine.config.macros.entries.insert(
                    "greet".to_string(),
                    crate::config::MacroEntry {
                        text: "hello".to_string(),
                        surface: crate::config::MacroSurface::Both,
                    },
                );
                app.open_edit_macros();
                let delete = app
                    .bindings
                    .first_key_reaching(Action::DeleteMacro, |_| true)
                    .expect("a delete-macro binding");
                app.handle_key(press(delete)).expect("stage the delete");
            }
            other => panic!("unknown confirmation {other}"),
        }
        app
    }

    /// The focus a confirmation is currently reporting.
    fn two_button_confirmation_focus(app: &App, which: &str) -> ConfirmFocus {
        match &app.prompt {
            PromptState::ConfirmDeleteTerminal { focus, .. }
            | PromptState::ConfirmCloseTab { focus, .. }
            | PromptState::ConfirmQuit { focus, .. }
            | PromptState::ConfirmDiscardFile { focus, .. }
            | PromptState::ConfirmCreateInitialCommit { focus, .. }
            | PromptState::ConfirmInitRepo { focus, .. }
            | PromptState::ConfirmUseExistingBranch { focus, .. } => *focus,
            PromptState::ConfirmKillRunning(prompt) => prompt.focus,
            PromptState::EditMacros {
                pending_delete: Some(pending),
                ..
            } => pending.focus,
            other => panic!("{which}: expected a confirmation, got {other:?}"),
        }
    }

    /// Every two-button confirmation OPENS with focus on the SAFE control, and
    /// the movement key moves that focus to the committing one and back.
    #[test]
    fn every_two_button_confirmation_names_its_focus_and_opens_on_cancel() {
        for which in TWO_BUTTON_CONFIRMATIONS {
            let mut app = open_two_button_confirmation(which);
            assert_eq!(
                two_button_confirmation_focus(&app, which),
                ConfirmFocus::Cancel,
                "{which}: a confirmation opens with focus on the safe control"
            );
            tap(&mut app, KeyCode::Tab);
            assert_eq!(
                two_button_confirmation_focus(&app, which),
                ConfirmFocus::Confirm,
                "{which}: the movement key moves focus onto the committing button"
            );
            tap(&mut app, KeyCode::Tab);
            assert_eq!(
                two_button_confirmation_focus(&app, which),
                ConfirmFocus::Cancel,
                "{which}: a two-control focus ring is its own inverse"
            );
        }
    }

    // ══════════════════════════════════════════════════════════════════════
    // `PromptState::StartupCommandLogs` is reachable: the read-logs journey
    // opens the picker, and the picker promotes to the fullscreen viewer.
    // ══════════════════════════════════════════════════════════════════════

    /// A click column maps to a character index by display width, so a click
    /// on a field holding CJK lands the caret on the glyph that was clicked,
    /// not up to three characters away from it.
    #[test]
    fn cursor_from_single_line_position_is_display_width_aware() {
        let area = Rect::new(0, 0, 40, 1);
        // Rendered as " 日本語abc" with prefix_width 1; the CJK glyphs are two
        // cells each, so the cells are:
        //   0 = pad, 1..2 = 日, 3..4 = 本, 5..6 = 語, 7 = a, 8 = b, 9 = c
        let text = "日本語abc";
        let at = |col: u16| cursor_from_single_line_position(text, area, 1, col);
        assert_eq!(at(1), 0, "first cell of 日 -> before 日");
        assert_eq!(at(2), 0, "second cell of 日 -> before 日");
        assert_eq!(at(3), "日".len(), "first cell of 本 -> before 本");
        assert_eq!(at(4), "日".len(), "second cell of 本 -> before 本");
        assert_eq!(at(5), "日本".len(), "first cell of 語 -> before 語");
        assert_eq!(at(7), "日本語".len(), "the letter a -> before a");
        assert_eq!(at(8), "日本語a".len(), "the letter b -> before b");
        assert_eq!(at(9), "日本語ab".len(), "the letter c -> before c");
        assert_eq!(at(30), text.len(), "past the end -> end of text");
    }

    #[test]
    fn cursor_from_single_line_position_handles_emoji() {
        let area = Rect::new(0, 0, 40, 1);
        let text = "🚀ab";
        let at = |col: u16| cursor_from_single_line_position(text, area, 1, col);
        assert_eq!(at(1), 0);
        assert_eq!(at(2), 0);
        assert_eq!(at(3), "🚀".len());
        assert_eq!(at(4), "🚀a".len());
        assert_eq!(at(99), text.len());

        // A ZWJ sequence is one two-cell glyph: the cell after it is the
        // next letter, never a position inside the sequence.
        let text = "👩\u{200d}💻ab";
        let at = |col: u16| cursor_from_single_line_position(text, area, 1, col);
        assert_eq!(at(1), 0);
        assert_eq!(at(2), 0);
        assert_eq!(at(3), "👩\u{200d}💻".len());
        assert_eq!(at(4), "👩\u{200d}💻a".len());
    }

    /// The row-to-item mapping for a list whose items are taller than one row.
    /// With `rows_per_item == 1` (every other overlay list) a row is an item;
    /// at 2 both of a run's lines resolve to that run.
    #[test]
    fn overlay_row_mapping_accounts_for_multi_row_items() {
        let list = Rect::new(10, 5, 30, 12);
        let at = |rows_per_item, row| {
            App::overlay_row_at_sized(list, 0, 3, rows_per_item, list.x + 1, row)
        };

        assert_eq!(at(1, list.y), Some(0));
        assert_eq!(at(1, list.y + 1), Some(1));
        assert_eq!(at(1, list.y + 2), Some(2));

        assert_eq!(at(2, list.y), Some(0), "a run's name line selects it");
        assert_eq!(
            at(2, list.y + 1),
            Some(0),
            "and so does its timestamp line, which must not select the NEXT run"
        );
        assert_eq!(
            at(2, list.y + 2),
            Some(1),
            "the second run starts two rows down"
        );
        assert_eq!(at(2, list.y + 5), Some(2));
        assert_eq!(
            at(2, list.y + 6),
            None,
            "and past the last run there is nothing to select"
        );

        // Scrolled: the offset counts ITEMS, not rows, on both paths.
        assert_eq!(
            App::overlay_row_at_sized(list, 4, 8, 2, list.x + 1, list.y + 2),
            Some(5)
        );
    }

    /// The resource monitor's row cursor must answer to the movement BINDINGS,
    /// like every other list in dux, so a user who rebound movement keeps it
    /// here too.
    #[test]
    fn the_resource_monitor_row_cursor_answers_to_the_movement_bindings() {
        let mut app = test_app(bindings_with_overrides(&[
            (Action::MoveDown, &["ctrl-n"]),
            (Action::MoveUp, &["ctrl-e"]),
        ]));
        app.prompt = PromptState::ResourceMonitor {
            rows: vec![
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: "dux".into(),
                    pid: Some(1),
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                },
                ResourceStats {
                    id: Some("s1".into()),
                    kind: ResourceKind::Agent,
                    label: "Agent".into(),
                    pid: Some(100),
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 1,
                    children: Vec::new(),
                },
            ],
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        let selected = |app: &App| match &app.prompt {
            PromptState::ResourceMonitor { selected_row, .. } => *selected_row,
            other => panic!("expected the resource monitor, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
            .expect("move down");
        assert_eq!(selected(&app), 1, "the bound key must move the cursor down");
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .expect("move up");
        assert_eq!(selected(&app), 0, "the bound key must move the cursor up");
    }

    /// The horizontal reverse key means the same thing in every modal.
    ///
    /// Three confirmations were left behind by the focus-ring migration:
    /// `ConfirmDeleteAgent` and `ConfirmNonDefaultBranch` gated reverse on
    /// `is_reverse_tab` alone, so the horizontal reverse key fell through to
    /// the forward arm and walked FORWARD in their three-stop rings, and
    /// `ConfigReloadFailed` had no reverse at all. Every migrated modal uses
    /// `focus_move_is_reverse`, which honours both.
    #[test]
    fn the_reverse_key_walks_backwards_in_every_three_stop_confirmation() {
        let reverse = KeyEvent::new(KeyCode::Left, KeyModifiers::NONE);

        // ── ConfirmDeleteAgent: Cancel -> Delete -> Checkbox.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmDeleteAgent {
            offer: crate::app::DeleteBranchOffer::Pending,
            attached: Vec::new(),
            delete_branch: Some(false),
            delete_other_branches: None,
            session_id: "s1".to_string(),
            agent_label: "b".to_string(),
            target: crate::app::DeleteAgentTarget::Managed {
                branch_name: "b".to_string(),
                worktree_shared: false,
            },
            focus: DeleteAgentFocus::Cancel,
            delete_worktree: false,
        };
        app.handle_key(reverse).expect("reverse");
        match &app.prompt {
            PromptState::ConfirmDeleteAgent { focus, .. } => assert_eq!(
                *focus,
                DeleteAgentFocus::WorktreeCheckbox,
                "reverse from the first stop must land on the LAST"
            ),
            other => panic!("expected the delete confirmation, got {other:?}"),
        }

        // ── ConfirmNonDefaultBranch: Cancel -> Add -> Checkbox.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmNonDefaultBranch {
            add: crate::app::PendingProjectAdd {
                path: "/tmp/project".to_string(),
                name: "project".to_string(),
            },
            current_branch: "feature".to_string(),
            kind: BranchWarningKind::Known {
                default_branch: "main".to_string(),
            },
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: true,
        };
        app.handle_key(reverse).expect("reverse");
        match &app.prompt {
            PromptState::ConfirmNonDefaultBranch { focus, .. } => assert_eq!(
                *focus,
                ConfirmNonDefaultBranchFocus::Checkbox,
                "reverse from the first stop must land on the LAST"
            ),
            other => panic!("expected the branch confirmation, got {other:?}"),
        }

        // ── ConfigReloadFailed: Close -> Apply -> Checkbox.
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfigReloadFailed {
            error: "boom".to_string(),
            recover_old_config: false,
            focus: ConfigReloadFailedFocus::Close,
            scroll: 0,
        };
        app.handle_key(reverse).expect("reverse");
        match &app.prompt {
            PromptState::ConfigReloadFailed { focus, .. } => assert_eq!(
                *focus,
                ConfigReloadFailedFocus::Checkbox,
                "reverse from the first stop must land on the LAST"
            ),
            other => panic!("expected the reload failure, got {other:?}"),
        }
    }

    #[test]
    fn a_raw_read_leaves_the_rest_of_a_burst_visible_to_poll() {
        use rustix::event::{PollFd, PollFlags, poll};
        use std::io::Write;

        let (mut writer, reader) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        writer.write_all(&[b'x'; 6000]).expect("write burst");
        let mut buf = [0u8; 4096];
        let n = super::read_raw_chunk(&reader, &mut buf).expect("read");
        assert!(n <= buf.len());

        let zero = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut pollfd = [PollFd::new(&reader, PollFlags::IN)];
        let ready = poll(&mut pollfd, Some(&zero)).expect("poll");
        assert_eq!(
            ready, 1,
            "the unread tail of the burst must still be readable"
        );
    }

    #[test]
    fn confirm_discard_file_shows_engine_refusal_through_set_engine_error_and_keeps_prefix() {
        use crate::statusline::StatusTone;
        use dux_core::operations::{InTheWay, OperationKind};
        use dux_core::prose::{Prose, ProseSegment};

        let mut app = test_app(default_bindings());
        let worktree = app
            .selected_session()
            .expect("selected session")
            .directory()
            .to_string();
        let short_wt = dux_core::home_path::shorten_home(std::path::Path::new(&worktree));

        // 1. Structured refusal from row_discard_file (worktree held by a removal claim)
        // shows the folder as a chip without adding "Discard failed: ".
        let claim = app
            .engine
            .worktree_ops()
            .claim_for_destructive(std::path::Path::new(&worktree))
            .expect("claim worktree");
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "a.txt".to_string(),
            kind: dux_core::model::ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };
        let calls_before = crate::app::ENGINE_REFUSAL_STATUS_CALLS.get();
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        drop(claim);
        assert_eq!(
            crate::app::ENGINE_REFUSAL_STATUS_CALLS.get(),
            calls_before + 1,
            "confirming a refused discard must show the refusal through the shared helper"
        );
        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            !app.status.text().starts_with("Discard failed:"),
            "structured refusal must not be wrapped: {}",
            app.status.text()
        );
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("discard refusal status");
        let segments = status_text
            .segments()
            .expect("discard refusal must carry prose segments");
        assert!(
            segments.contains(&ProseSegment::Name {
                name: short_wt,
                quoted: false,
            }),
            "folder must be a chip segment: {segments:?}"
        );

        // 2. Shared helper handles InTheWay and git::Refusal without "Discard failed: ",
        // while keeping "Discard failed: " for plain errors.
        app.set_engine_error_or(
            &anyhow::Error::new(InTheWay {
                id: "op-cfg-9".to_string(),
                kind: OperationKind::ConfigWrite,
            }),
            |err| format!("Discard failed: {err}").into(),
        );
        assert!(
            !app.status.text().contains("op-cfg-9")
                && !app.status.text().starts_with("Discard failed:")
                && app
                    .status
                    .text()
                    .contains("still being written to config.toml"),
            "InTheWay must go through terminal_refusal: {}",
            app.status.text()
        );

        app.set_engine_error_or(
            &anyhow::Error::new(dux_core::git::Refusal::prose(
                Prose::new().text("Cannot discard ").name("a.txt").text("."),
            )),
            |err| format!("Discard failed: {err}").into(),
        );
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .expect("git refusal status");
        assert!(
            status_text
                .segments()
                .is_some_and(|segs| segs.contains(&ProseSegment::Name {
                    name: "a.txt".into(),
                    quoted: false,
                })),
            "git::Refusal must keep its chips: {:?}",
            status_text.segments()
        );

        app.set_engine_error_or(&anyhow::anyhow!("boom"), |err| {
            format!("Discard failed: {err}").into()
        });
        assert_eq!(app.status.text(), "Discard failed: boom");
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

    /// The macro editor names the macro it saves, deletes or fails to save as a
    /// chip.
    #[test]
    fn macro_statuses_draw_the_macro_as_a_chip() {
        // 1. Macro saved.
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " there");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");
        assert!(
            status_chip_names(&app, "macro saved").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        // 2. Macro deleted.
        let mut app = app_with_two_macros();
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "hello".to_string(),
                crate::config::MacroSurface::Agent,
            )],
            selected: 0,
            editing: None,
            pending_delete: Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: ConfirmFocus::Confirm,
            }),
        };
        app.resolve_confirm_delete_macro(ConfirmAnswer::Confirm);
        assert!(
            status_chip_names(&app, "macro deleted").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        // 3. A save and a delete the config write refuses: the macro is still
        // named, so the failure carries it too. The config file is a folder, so
        // the write cannot land.
        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        let _ = std::fs::remove_file(&config_path);
        std::fs::create_dir(&config_path).expect("a folder in the config's place");
        open_macro_editor_on_body(&mut app);
        type_chars(&mut app, " again");
        app.handle_key(key(KeyCode::Esc)).expect("leave edit mode");
        set_macro_focus(&mut app, MacroEditFocus::Save);
        app.handle_key(key(KeyCode::Enter)).expect("activate Save");
        assert!(
            status_chip_names(&app, "macro save failed").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        let _ = std::fs::remove_file(&config_path);
        std::fs::create_dir(&config_path).expect("a folder in the config's place");
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "hello".to_string(),
                crate::config::MacroSurface::Agent,
            )],
            selected: 0,
            editing: None,
            pending_delete: Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: ConfirmFocus::Confirm,
            }),
        };
        app.resolve_confirm_delete_macro(ConfirmAnswer::Confirm);
        assert!(
            status_chip_names(&app, "macro delete failed").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// Put one macro in the config and open the macro bar on it.
    fn macro_bar_on_one(app: &mut App, name: &str) {
        app.engine.config.macros.entries.clear();
        app.engine.config.macros.entries.insert(
            name.to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        app.input_target = InputTarget::Agent;
        app.session_surface = SessionSurface::Agent;
        app.macro_bar = Some(MacroBarState {
            input: TextInput::new(),
            selected: 0,
            previous_input_target: InputTarget::Agent,
        });
    }

    /// Assert the macro bar's sentence names "greet" as a chip.
    fn assert_macro_as_a_chip(app: &App, context: &str) {
        assert!(
            status_chip_names(app, context).contains(&"greet".to_string()),
            "{context}: {}",
            app.status.text()
        );
    }

    /// A macro picked from the macro bar names itself as a chip whether it was
    /// sent or one of the four ways it was not.
    #[test]
    fn macro_bar_statuses_draw_the_macro_as_a_chip() {
        // 1. Sent: a live program takes the write.
        let mut app = test_app(default_bindings());
        install_cat_pty(&mut app);
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert_eq!(app.status.message(), "Sent macro \"greet\".");
        assert_macro_as_a_chip(&app, "macro sent");

        // 2. Nothing is running in the terminal to receive it.
        let mut app = test_app(default_bindings());
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status
                .text()
                .contains("nothing is running in this terminal"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro stopped");

        // 3. Nobody is driving the terminal yet.
        let (mut app, _recorded, _seat) =
            crate::app::pty_ownership::tests::app_with_a_live_pty_running("cat");
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status
                .text()
                .contains("nothing is driving this terminal yet"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro free");

        // 4. Another device drives the terminal.
        let (mut app, _recorded, seat) =
            crate::app::pty_ownership::tests::app_with_a_live_pty_running("cat");
        let browser = seat.owners.next_conn_id();
        seat.owners
            .claim_for_resize(
                "session-1-slot",
                browser,
                dux_core::pty_owners::ResizeIntent::TakeOver {
                    expected_owner: None,
                },
                Some("Chrome"),
                |_| {},
            )
            .epoch
            .expect("the browser took the row");
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status
                .text()
                .contains("Chrome is driving this terminal"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro elsewhere");

        // 5. The terminal's write queue is full: a program that reads nothing
        // fills it for good once a wait frees no room in it.
        let mut app = test_app(default_bindings());
        let client = PtyClient::spawn(
            "sh",
            &[
                "-c".to_string(),
                "stty raw -echo; printf '\\033[?2004hready'; while :; do sleep 1; done".to_string(),
            ],
            std::path::Path::new("."),
            5,
            80,
            100,
        )
        .expect("spawn a program that reads nothing");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !client.has_bracketed_paste() {
            assert!(
                std::time::Instant::now() < deadline,
                "the program never said ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the program's write queue never stayed full"
            );
            while client.enqueue_bytes(b"q") {}
            std::thread::sleep(std::time::Duration::from_millis(50));
            if !client.enqueue_bytes(b"q") {
                break;
            }
        }
        app.engine.providers.insert(
            TabId::new(app.engine.sessions[0].slot_tab_id().to_string()),
            client,
        );
        macro_bar_on_one(&mut app, "greet");
        app.handle_macro_bar_key(key(KeyCode::Enter));
        assert!(
            app.status.text().contains("write queue is full"),
            "{}",
            app.status.text()
        );
        assert_macro_as_a_chip(&app, "macro dropped");
    }

    /// The macro editor's two refusals name the macro as a chip.
    #[test]
    fn macro_editor_refusals_draw_the_macro_as_a_chip() {
        // 1. The macro has no text yet.
        let mut app = app_with_two_macros();
        open_macro_editor_on_body(&mut app);
        if let PromptState::EditMacros {
            editing: Some(state),
            ..
        } = &mut app.prompt
        {
            state.text_input.set_text(String::new());
        }
        app.save_macro_edit();
        assert!(
            status_chip_names(&app, "macro with no text").contains(&"greet".to_string()),
            "{}",
            app.status.text()
        );

        // 2. The name another macro already uses.
        let mut app = app_with_two_macros();
        open_macro_editor(&mut app);
        if let PromptState::EditMacros {
            editing: Some(state),
            ..
        } = &mut app.prompt
        {
            state.name_input.set_text("farewell".to_string());
        }
        app.save_macro_edit();
        assert!(
            status_chip_names(&app, "macro name in use").contains(&"farewell".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// A macro delete the config write refused says the macro is gone for this
    /// session and the save failed, not that it somehow stayed active.
    #[test]
    fn a_macro_delete_the_config_refuses_says_the_macro_is_gone_but_unsaved() {
        let mut app = app_with_two_macros();
        let config_path = app.engine.paths.config_path.clone();
        let _ = std::fs::remove_file(&config_path);
        std::fs::create_dir(&config_path).expect("a folder in the config's place");
        app.prompt = PromptState::EditMacros {
            entries: vec![(
                "greet".to_string(),
                "hello".to_string(),
                crate::config::MacroSurface::Agent,
            )],
            selected: 0,
            editing: None,
            pending_delete: Some(crate::app::PendingMacroDelete {
                name: "greet".to_string(),
                focus: ConfirmFocus::Confirm,
            }),
        };
        app.resolve_confirm_delete_macro(ConfirmAnswer::Confirm);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        let text = app.status.text();
        assert!(
            text.contains("is removed for this session"),
            "the sentence must say the macro is gone: {text}"
        );
        assert!(
            text.contains("saving to config failed"),
            "the sentence must say the save failed: {text}"
        );
        assert!(
            !text.contains("active this session"),
            "the macro is not active anywhere: {text}"
        );
        let cause = text
            .split_once("saving to config failed: ")
            .expect("the cause follows the colon")
            .1;
        assert!(
            cause.contains("config.toml"),
            "the sentence keeps the cause the save reported: {text}"
        );
    }

    /// Every name a create request carries that its busy sentence must draw as
    /// a chip, under the agent name "feature".
    fn create_request_chip_names(request: &CreateAgentRequest) -> Vec<String> {
        match request {
            CreateAgentRequest::NewProject { project, .. } => {
                vec!["feature".to_string(), project.name.clone()]
            }
            CreateAgentRequest::PullRequest {
                project, number, ..
            } => vec![
                "feature".to_string(),
                format!("PR #{number}"),
                project.name.clone(),
            ],
            CreateAgentRequest::Standalone { folder, .. } => vec![
                "feature".to_string(),
                dux_core::home_path::shorten_home(folder),
            ],
            CreateAgentRequest::StandaloneInNewFolder { root, .. } => vec![
                "feature".to_string(),
                dux_core::home_path::shorten_home(&dux_core::agent_folders::folder_path_for(
                    root, "feature",
                )),
            ],
            CreateAgentRequest::ForkSession { source_label, .. } => {
                vec!["feature".to_string(), source_label.clone()]
            }
            CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path,
                ..
            } => vec![
                "feature".to_string(),
                worktree_path.display().to_string(),
                project.name.clone(),
            ],
            CreateAgentRequest::ForkExternalWorktree {
                project,
                source_label,
                ..
            } => vec![
                "feature".to_string(),
                source_label.clone(),
                project.name.clone(),
            ],
        }
    }

    /// One create of every kind, for the busy-sentence test below.
    fn every_create_request() -> Vec<CreateAgentRequest> {
        let app = test_app(default_bindings());
        let project = app.engine.projects[0].clone();
        let session = app.engine.sessions[0].clone();
        let provider = ProviderKind::from_str("codex");
        let folder = std::path::PathBuf::from("/tmp/demo");
        vec![
            CreateAgentRequest::NewProject {
                project: project.clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            CreateAgentRequest::PullRequest {
                project: project.clone(),
                host: "github.com".to_string(),
                owner_repo: "octo/hello".to_string(),
                number: 42,
                title: "Fix".to_string(),
                state: "OPEN".to_string(),
                head_branch: "pr-head".to_string(),
                custom_name: None,
                use_existing_branch: false,
                review_copy: ReviewCopyConsent::default(),
                ask_id: None,
                agents: Vec::new(),
                cloned: None,
            },
            CreateAgentRequest::Standalone {
                folder: folder.clone(),
                title: "feature".to_string(),
                provider: provider.clone(),
            },
            CreateAgentRequest::StandaloneInNewFolder {
                root: folder.clone(),
                title: "feature".to_string(),
                provider,
            },
            CreateAgentRequest::ForkSession {
                project: project.clone(),
                source_session: Box::new(session),
                source_label: "source".to_string(),
                custom_name: None,
            },
            CreateAgentRequest::ExistingManagedWorktree {
                project: project.clone(),
                worktree_path: folder.clone(),
                branch_name: "source".to_string(),
                custom_name: None,
            },
            CreateAgentRequest::ForkExternalWorktree {
                project,
                source_worktree_path: folder,
                source_label: "source".to_string(),
                source_branch: "source".to_string(),
                custom_name: None,
            },
        ]
    }

    /// The refusals a create meets before it starts, and every busy sentence it
    /// shows, name the agent and project as chips.
    #[test]
    fn create_statuses_draw_agent_and_project_names_as_chips() {
        // The project the create was for is gone.
        let mut app = test_app(default_bindings());
        let mut gone = app.engine.projects[0].clone();
        gone.id = "project-gone".to_string();
        app.continue_create_agent_after_preflight(
            CreateAgentRequest::NewProject {
                project: gone,
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            "feature".to_string(),
            dux_core::git::CreateAgentBranchPlan::Fresh,
        );
        assert!(
            status_chip_names(&app, "create for a gone project").contains(&"feature".to_string()),
            "{}",
            app.status.text()
        );

        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::MacroText;
        app.continue_create_agent_after_preflight(
            CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            "feature".to_string(),
            dux_core::git::CreateAgentBranchPlan::ExistingBranch {
                location: dux_core::git::BranchLocation::Local,
            },
        );
        assert!(
            status_chip_names(&app, "existing branch create").contains(&"feature".to_string()),
            "{}",
            app.status.text()
        );

        // Every busy sentence a create shows names every name its request
        // carries: the agent, the project, the source agent, the folder and the
        // pull request.
        for request in every_create_request() {
            let busy = App::create_agent_request_message(&request, "feature");
            assert!(
                busy.segments().is_some(),
                "busy was built from a flattened string: {:?}",
                busy.message()
            );
            let names = status_text_chip_names(&busy);
            for expected in create_request_chip_names(&request) {
                assert!(
                    names.contains(&expected),
                    "{expected:?} must be a chip in {busy:?}"
                );
            }
        }

        // The busy keeps every chip it carries from the dispatch to the line.
        let mut app = test_app(default_bindings());
        let request = CreateAgentRequest::NewProject {
            project: app.engine.projects[0].clone(),
            custom_name: Some("feature".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let busy = App::create_agent_request_message(&request, "feature");
        app.dispatch_create_agent_request(request, busy.clone())
            .expect("dispatch the create");
        drain_worker_events_until(&mut app, "the dispatched busy", |app| {
            app.status.text().contains("Creating a new agent worktree")
        });
        let (_, _, shown) = app
            .status
            .most_recent_tui_status()
            .expect("the dispatched busy is on the line");
        assert!(
            shown.message().contains("Creating a new agent worktree"),
            "{}",
            shown.message()
        );
        let busy_names = status_text_chip_names(&busy);
        let shown_names = status_text_chip_names(&shown);
        for name in busy_names {
            assert!(
                shown_names.contains(&name),
                "{name:?} left the busy on its way to the line: {shown:?}"
            );
        }
    }

    /// Confirming a create onto a branch that already exists names that branch
    /// and the project as chips.
    #[test]
    fn the_existing_branch_create_busy_draws_the_branch_and_project_as_chips() {
        let mut app = test_app(default_bindings());
        let request = CreateAgentRequest::NewProject {
            project: app.engine.projects[0].clone(),
            custom_name: None,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        app.prompt = PromptState::ConfirmUseExistingBranch {
            request,
            branch_name: "feature".to_string(),
            location: crate::git::BranchLocation::Local,
            focus: ConfirmFocus::Confirm,
        };
        app.resolve_confirm_use_existing_branch(ConfirmAnswer::Confirm);
        drain_worker_events_until(&mut app, "existing-branch create busy", |app| {
            app.status.text().contains("Attaching to existing branch")
        });
        let names = status_chip_names(&app, "existing-branch create busy");
        assert!(
            names.contains(&"feature".to_string()),
            "the branch must be a chip: {}",
            app.status.text()
        );
        assert!(
            names.contains(&"demo".to_string()),
            "the project must be a chip: {}",
            app.status.text()
        );
    }

    /// The check whether a new agent's name is already a branch, when its worker
    /// stops, says so and names the branch as a chip.
    #[test]
    fn a_stopped_branch_name_check_chips_the_branch() {
        let mut app = test_app(default_bindings());
        let mut input = crate::app::text_input::TextInput::new();
        input.set_text("feature".to_string());
        app.prompt = PromptState::NameNewAgent {
            request: CreateAgentRequest::NewProject {
                project: app.engine.projects[0].clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
            input,
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        };
        crate::app::ui_jobs::fail_next_ui_job_worker();
        app.confirm_name_new_agent_prompt()
            .expect("confirm the agent name");

        drain_until(&mut app, "the stopped branch check", |app| {
            app.status
                .text()
                .contains("could not check whether a branch named")
        });
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        let names = status_chip_names(&app, "the stopped branch check");
        assert!(
            names.contains(&"feature".to_string()),
            "the branch must be a chip: {}",
            app.status.text()
        );
    }
}
