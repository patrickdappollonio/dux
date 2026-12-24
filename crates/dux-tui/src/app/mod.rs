#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

use crate::app::background_server::ReloadListenerChanges;
use crate::numeric::u128_to_usize_wrapping;
use crate::numeric::usize_to_i64;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::{Write as _, stdout};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, MouseButton, MouseEvent,
};
use crossterm::execute;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::clipboard::Clipboard;
use crate::config::{Config, DuxPaths, MacroSurface, ensure_config, validate_keys};
use crate::diff::SyntaxCache;
use crate::editor::DetectedEditor;
use crate::git;
use crate::keybindings::{Action, InteractiveBytePatterns, RuntimeBindings};
use crate::lockfile::SingleInstanceLock;
use crate::logger;
#[cfg(test)]
use crate::model::SessionStatus;
use crate::model::{
    AgentSession, ChangedFile, CompanionTerminalStatus, Project, ProviderKind, SessionSurface,
};
#[cfg(test)]
use chrono::Utc;
use components::FocusStep;

use crate::pty::PtyClient;
use crate::pty::TerminalSnapshot;
use crate::statusline::{BUSY_TIMEOUT, KeyedStatusController, StatusTone};
use crate::storage::SessionStore;
use crate::theme::Theme;
use dux_core::attachments::Attachments;
use dux_core::changes_status::ChangedFilesFailures;
use dux_core::clone_project::Clones;
use dux_core::engine::{
    BranchSyncWait, GhProbeState, PrSyncControl, ReloadOrigin, RemovalCoordination,
};
use dux_core::engine::{Command, Engine, WaitedSave};
use dux_core::ids::{SessionIdRef, TabId, TabIdRef};
pub(crate) use dux_core::model::CompanionTerminal;
pub(crate) use dux_core::model::{TerminalOwner, TerminalOwnerRef};
use dux_core::operations::Operations;
use dux_core::process_sessions::AgentProcessRegistry;

use text_input::TextInput;

#[cfg(test)]
pub(crate) use dux_core::worker::{
    AgentLaunchReadyData, CreateAgentBranchInspection, ProcessInfo, ResourceKind,
};
pub(crate) use dux_core::worker::{
    BranchWarningKind, BrowserEntry, CreateAgentRequest, ProjectWorktreeEntry, ResourceStats,
    WorkerEvent,
};

/// The one status key for the interface's current-state hint: there is only one
/// current state to describe. See [`App::set_ui_hint`].
pub(crate) const UI_HINT_KEY: &str = "tui-ui-hint";

/// Status key for the instruction an open modal puts on the line. See
/// [`App::set_prompt_hint`].
pub(crate) const PROMPT_HINT_KEY: &str = "tui-prompt-hint";

/// Maximum agent-passthrough bytes per tick; a larger burst is carried to the
/// next tick so one forward cannot stall the run loop on a blocking `write_all`.
const HOST_FORWARD_MAX_PER_TICK: usize = 32 * 1024;

/// A persistently broken stdout logs at most once per interval, not every tick.
const HOST_FORWARD_ERROR_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// How dux opens an address: a seam so every URL-opening surface is testable
/// without a browser window. Production holds [`default_url_opener`].
pub(crate) type UrlOpener = Arc<dyn Fn(&str) -> anyhow::Result<()> + Send + Sync>;

/// The production opener: the platform's URL launcher, spawned detached.
pub(crate) fn default_url_opener() -> UrlOpener {
    Arc::new(|url: &str| dux_core::browser::open_url(url))
}

pub(crate) struct StartupRerunInputs {
    pub(crate) project: Project,
    /// The command, trimmed and non-empty.
    pub(crate) command: String,
    pub(crate) env: Vec<(String, String)>,
}

/// A left press on an OSC 8 link: the press decides what to withhold, the
/// release acts. A new press, focus loss, resize or surface switch retires it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingLinkClick {
    pub(crate) button: MouseButton,
    /// The surface selected when the press landed, so a release after a switch
    /// is not this gesture's.
    pub(crate) surface: Option<String>,
    pub(crate) part: CenterPart,
    pub(crate) uri: String,
    /// Withhold this gesture's press, drag and release from the child.
    pub(crate) suppress: bool,
    /// The release may still open the address (see `link_release_opens`).
    pub(crate) open: bool,
    /// Where the press landed, in screen coordinates, for the travel test.
    pub(crate) column: u16,
    pub(crate) row: u16,
}

/// Whether an intercepted scroll key in raw input scrolls dux's own
/// scrollback or always reaches the child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawScroll {
    /// It scrolls only while the pane is already scrolled back; otherwise the
    /// child gets the key.
    WhenScrolledBack,
    Never,
}

enum RawSeqAction {
    /// A dux binding matched. The key, when the sequence was decoded, is what
    /// reaches the child if the action falls through to it.
    Intercept(
        Action,
        RawScroll,
        Vec<u8>,
        Option<crossterm::event::KeyEvent>,
    ),
    Mouse(MouseEvent, Vec<u8>),
    /// The host's bytes, for the child as they are.
    Forward(Vec<u8>),
    /// A decoded key, for the child as its classic bytes.
    ForwardKey(crossterm::event::KeyEvent, Vec<u8>),
}

#[derive(Default)]
struct DemotedInputPatterns {
    /// Whether the take-over card covers the pane, which is when these apply.
    card_covers: bool,
    palette: Vec<Vec<u8>>,
    takeover: Vec<Vec<u8>>,
}

/// Whether a batch of raw input forwarded a bracketed paste whose line endings
/// were normalized on the way, which counts as typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NormalizedPaste {
    Forwarded,
    None,
}

struct RawInputPlan {
    actions: Vec<RawSeqAction>,
    /// For each action, the index of the sequence it was classified from.
    origins: Vec<usize>,
    normalized_paste_forwarded: bool,
}

/// How a raw-input batch ended before its last action.
struct RawBatchEnd {
    should_exit: bool,
    /// The action after which the rest of the read is left for whichever
    /// reader takes input next.
    hand_on_after: usize,
}

struct RawInputDispatch {
    forward_batch: Vec<u8>,
    is_scrolled_back: bool,
    may_write_pty: bool,
    needs_selection_clear: bool,
    forwarded: raw_forward::ForwardedInput,
}

enum RawInputFlow {
    Continue,
    Return(bool),
}

enum KeyRoute {
    Continue,
    Return(bool),
}

/// Who a key pressed in the typeable center pane belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyClaim {
    /// Typing: the agent would get it.
    Typing,
    /// A dux chord.
    Dux,
}

/// Where a mouse press landed relative to the open overlay's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PressPlace {
    /// Outside the frame, which dismisses most overlays.
    Outside,
    /// Inside it.
    Inside,
}

/// Whether the child asked for mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MouseReporting {
    /// It did, so it wants wheel events.
    On,
    /// It did not.
    Off,
}

struct BrowseProjectsFooterKeys {
    close: String,
    search: String,
    open: String,
    goto: String,
    exit_path: String,
}

struct AgentTerminalContext {
    active_surface: SessionSurface,
    terminal_status: CompanionTerminalStatus,
    is_input: bool,
    receives_keys: bool,
    /// Whether the part this context describes is the focused one.
    part_focus: crate::theme::FocusState,
    session_id: Option<String>,
    focused_tab: Option<String>,
    provider_name: Option<String>,
    session_active: bool,
}

struct TerminalSidebarRow {
    /// The row's first tab, which the row is named after.
    id: String,
    /// Every tab of the row, the first included.
    tabs: Vec<String>,
    display_title: Option<String>,
    owner_name: String,
    standalone: bool,
    /// Every tab of it is closing.
    closing: bool,
}

struct SidebarListGeometry {
    search_area: Option<Rect>,
    content: Rect,
    body: Rect,
    top_pad_y: Option<u16>,
}

#[derive(Clone, Copy)]
struct AgentRowCues {
    /// What the state word is decided from; its `needs_attention` is not gated
    /// on the agent being active.
    facts: dux_core::row_state::AgentRowFacts,
    /// The leading glyph; it animates for an Active agent only, while the static
    /// state word still uses the ungated facts.
    mark: AgentRowMark,
    deleting: bool,
}

/// What an agent row's leading glyph shows, from the same ladder as its state word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentRowMark {
    /// The blinking dot in the attention color: the agent needs the person.
    NeedsYou,
    /// The blinking dot in the error color: a failed turn nobody has looked at.
    Failed,
    /// The typing glyph.
    Typing,
    /// The working spinner.
    Working,
    /// The status's steady dot.
    Steady,
}

struct PrReferenceResolutionAnswer {
    raw_input: String,
    repository: String,
    result: Result<dux_core::pr_reference::ReferenceResolution, String>,
    offer: Option<dux_core::pr_reference::PullRequestCloneFacts>,
    clone_unavailable: Option<String>,
    status_op_id: Option<String>,
}

struct ChangedFilesAnswer {
    worktree: PathBuf,
    error: Option<String>,
}

struct DrainedEventMetadata {
    pr_lookup_completion: Option<(String, bool)>,
    /// A clone's worker answered: its op id, and whether it refused or failed.
    clone_completion: Option<(String, bool)>,
    checkout_inspect_completion: Option<String>,
    reference_resolution: Option<PrReferenceResolutionAnswer>,
    changed_files_answer: Option<ChangedFilesAnswer>,
}

struct PruneViewContext {
    selected_session: Option<String>,
    focused_tab: Option<String>,
    /// The selected agent's slot tab as it was BEFORE the sweep, which a clean
    /// exit of that tab moves.
    selected_slot_tab: Option<String>,
    tab_providers: HashMap<String, String>,
    /// The selected agent's strip as it stood BEFORE the sweep, which a tab that
    /// exited cleanly leaves: the view lands beside where that tab was.
    strip_before: Vec<String>,
}

/// Whether an agent's working copy is on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkingCopy {
    /// Its directory is gone.
    Missing,
    /// Its directory is gone, and a look found a folder at its path dux cannot confirm it made, so dux
    /// offers no recreate for it.
    MissingReplaced,
    Present,
}

/// Whether a multiline field is engaged for typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldEngagement {
    /// Every key goes to the text.
    Engaged,
    /// The modal owns the keys.
    Unengaged,
}

/// Whether the changes pane lists any staged files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagedFiles {
    /// It does, so the staged list and the commit box are reachable.
    Present,
    Absent,
}

/// Whether a worker-fed list has its answer yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listing {
    /// The worker has not answered.
    Loading,
    Loaded,
}

/// Whether a changes-tree folder listing puts a busy status on the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListingStatus {
    /// It does, keyed to the folder.
    Announced,
    /// It does not (a background refresh).
    Silent,
}

/// Whether a click on a list row was the second of a double-click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClickCount {
    /// It was, so the row is also picked.
    Double,
    /// It only places the cursor.
    Single,
}

/// Whether the agent list folds its inactive agents behind the Inactive toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InactiveTail {
    /// They are hidden behind the toggle.
    Collapsed,
    /// They are listed.
    Expanded,
}

/// Whether the live search shows the agent list in its usual order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListSearchOrder {
    /// Every row is where it would be without the search's ranking.
    Usual,
    /// The search moved some agents after others they usually come before.
    Rearranged,
}

/// What the status line showed when the command palette last opened.
#[derive(Default)]
pub(crate) enum PaletteOpenedOver {
    /// The palette has not opened since the line was last cleared from it.
    #[default]
    NotRecorded,
    /// The line was empty when the palette opened.
    EmptyLine,
    /// The line was showing this status when the palette opened.
    Status(dux_core::statusline::ShownStatus),
}

impl PaletteOpenedOver {
    fn from_line(shown: Option<dux_core::statusline::ShownStatus>) -> Self {
        shown.map_or(Self::EmptyLine, Self::Status)
    }
}

/// Which side panes are collapsed or hidden.
#[derive(Default)]
pub(crate) struct PaneFlags {
    pub(crate) left_collapsed: bool,
    pub(crate) right_collapsed: bool,
    pub(crate) right_hidden: bool,
}

/// How the agent list's Inactive tail is folded.
#[derive(Default)]
pub(crate) struct InactiveTailState {
    /// Whether the flat list's "Inactive" tail (detached/exited agents) is
    /// collapsed; starts collapsed.
    pub(crate) collapsed: bool,
    /// Set once the user toggles the Inactive section by hand. Until then it
    /// auto-expands when every agent is inactive and collapses when any is active.
    pub(crate) overridden: bool,
}

/// How reading the terminal is going.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TerminalReading {
    #[default]
    Reading,
    /// The last read failed in a way that may pass, so the next read waits a
    /// poll's length first.
    Failed,
    /// A read returned nothing or said the terminal is gone: a hung-up
    /// terminal polls ready forever, so it is never read again.
    Ended,
}

/// The bracketed paste being read from raw input, if any.
#[derive(Default)]
pub(crate) struct RawPaste {
    /// True while processing bytes between bracket-paste markers
    /// (`ESC[200~` … `ESC[201~`); intercept matching is skipped inside a paste.
    pub(crate) in_bracket: bool,
    /// Unwrap a paste for a child without DECSET 2004: strip the markers and
    /// normalize newlines, decided at the opening marker.
    pub(crate) normalize: bool,
    /// The open paste's newline normalizer, carrying a trailing CR across read
    /// chunks so a CR-LF pair split over two reads collapses to one CR.
    pub(crate) newlines: crate::raw_input::PasteNewlines,
    /// Whether the last paste marker written to the program opened a paste.
    pub(crate) program_in_paste: bool,
}

/// The rest of a paste that a hand-over cut off, being dropped.
pub(crate) struct CutPaste {
    pub(crate) rest: crate::raw_input::PasteRemainder,
    /// Whether the run loop's input poll has seen the hand-over that cut it off.
    pub(crate) hand_over_seen: bool,
}

#[cfg(test)]
thread_local! {
    /// The time the rest of a cut-off paste is measured by on this thread, in
    /// place of the clock, for a test that sets how much time passes.
    pub(crate) static PASTE_CLOCK: Cell<Option<Instant>> = const { Cell::new(None) };

    /// Count of [`App::engine_refusal_status`] calls on this thread, for tests
    /// checking that a confirm path uses the shared helper.
    pub(crate) static ENGINE_REFUSAL_STATUS_CALLS: Cell<usize> = const { Cell::new(0) };

    /// Count of [`App::pull_request_branches`] calls on this thread, for a test
    /// counting how often one drawn frame builds the branch view.
    pub(crate) static PULL_REQUEST_BRANCH_BUILDS: Cell<usize> = const { Cell::new(0) };
}

/// The time the rest of a cut-off paste is measured by.
fn paste_clock() -> Instant {
    #[cfg(test)]
    if let Some(now) = PASTE_CLOCK.get() {
        return now;
    }
    Instant::now()
}

/// The tips screen's logo, as last drawn.
#[derive(Default)]
pub(crate) struct WelcomeLogo {
    /// Whether the ASCII logo was rendered in the previous frame.
    pub(crate) visible: bool,
    /// When true, show the alternate (duck) logo instead of the text logo.
    pub(crate) alt: bool,
}

/// Display settings read from config at startup and on reload.
#[derive(Default)]
pub(crate) struct ViewPrefs {
    pub(crate) show_diff_line_numbers: bool,
    pub(crate) pr_banner_at_bottom: bool,
}

/// In-flight guards and intent for the web server this surface starts.
#[derive(Default)]
pub(crate) struct ServingFlags {
    /// In-flight guard for the server-flip pre-flight: while set, a repeat
    /// invocation is refused instead of spawning a second worker.
    pub(crate) flip_preflight_pending: bool,
    /// The background server's bind pre-flight guard, for the same reason.
    pub(crate) background_preflight_pending: bool,
    /// Whether a background listener is wanted, distinct from whether one is
    /// serving: during the bind pre-flight a stop must still be honoured.
    pub(crate) background_wanted: bool,
}

/// Where the agent list's cursor stands relative to its rows.
#[derive(Default)]
pub(crate) struct LeftRowsState {
    /// Whether the list has been built at least once: before that the cursor
    /// takes the first row, and after it an empty list is a cursor on nothing.
    pub(crate) built: bool,
    /// The cursor is on no row, held as an index one past the end; this
    /// surface's next move puts it on a row.
    pub(crate) cursor_parked: bool,
    /// The first item the last frame drew; the next frame starts from it.
    pub(crate) top: usize,
    /// The greatest `top` that still fills the list, as the last frame measured it.
    pub(crate) last_top: usize,
    /// The cursor the wheel last moved the rows under. While the cursor is
    /// still there, a frame keeps the rows where the wheel left them, even
    /// with the cursor out of view; once it moves, the frame shows it again.
    pub(crate) wheel_left_cursor_at: Option<usize>,
}

/// One-shot facts this surface records for itself and spends later.
#[derive(Default)]
pub(crate) struct OneShotNotes {
    pub(crate) force_redraw: bool,
    /// Set when a drained reaction was the companion's to follow up on: its
    /// web-owned mutation of shared state forces this surface to rebuild.
    pub(crate) companion_followup_ran: bool,
    /// Whether the agent create in flight was started here. A create mints its
    /// session id in a worker, so it is spent by the create's own outcome.
    pub(crate) create_agent_started_here: bool,
}

/// Whether an apply asked for a reload to build the project list its reload's
/// worker could not build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectListReload {
    NotAsked,
    AskedAfterAFailedWorker,
}

pub(crate) struct App {
    pub(crate) engine: Engine,
    pub(crate) bindings: RuntimeBindings,
    /// Whether this run decodes extended keys by meaning and sends each child
    /// classic bytes; set when the run starts.
    pub(crate) extended_keys: crate::keybindings::ExtendedKeys,
    /// The `[ui] extended_keys` value this run started with, its tmux probes
    /// and the keys typed while dux asked the host terminal about Kitty keys.
    pub(crate) host_keys: crate::host_keys::HostKeysState,
    pub(crate) selected_left: usize,
    /// The terminal ids `LeftItem::Terminal` indexes into, built with the list:
    /// the first tab of each project or standalone terminal row.
    pub(crate) left_terminals: Vec<String>,
    /// The engine's row id behind each `left_terminals` entry, so the cursor
    /// finds its row after the row's first tab closed or moved.
    pub(crate) left_terminal_rows: HashMap<String, String>,
    /// The tab each project or standalone terminal row showed last, by row id.
    pub(crate) terminal_row_shown: HashMap<String, String>,
    /// Each agent's center layout, runtime only, so a restart opens every agent
    /// in the split again.
    pub(crate) dock_layouts: HashMap<String, DockLayout>,
    /// The terminal each agent's dock showed last, by agent id.
    pub(crate) dock_active: HashMap<String, String>,
    /// The dock strip as it was last drawn, in order, so a terminal that ends
    /// on screen hands the dock to its neighbour in the strip the user saw.
    pub(crate) last_dock_strip: Option<Vec<String>>,
    /// The layout of a stopped agent on screen: it opens on its terminal whatever
    /// was remembered, and starting it returns to the remembered one.
    pub(crate) stopped_layout: Option<(String, DockLayout)>,
    pub(crate) right_section: RightSection,
    pub(crate) files_index: usize,
    /// The first row each changes list drew, carried across frames so a click or
    /// a key step moves the window only as far as the selection needs.
    pub(crate) unstaged_window_start: usize,
    pub(crate) staged_window_start: usize,
    pub(crate) files_search: TextInput,
    pub(crate) files_search_active: bool,
    pub(crate) commit_input: TextInput,
    /// A commit running on a worker: its status key and the message it committed;
    /// the final clears `commit_input` only while it still holds that message.
    pub(crate) pending_commit: Option<(String, String)>,
    pub(crate) left_width_pct: u16,
    pub(crate) right_width_pct: u16,
    pub(crate) terminal_dock_pct: u16,
    pub(crate) staged_pane_height_pct: u16,
    pub(crate) commit_pane_height_pct: u16,
    pub(crate) focus: FocusPane,
    pub(crate) center_mode: CenterMode,
    pub(crate) resize_mode: bool,
    pub(crate) help_scroll: Option<u16>,
    pub(crate) last_help_height: u16,
    pub(crate) last_help_lines: u16,
    /// Visible height and total line count of the first-load modal's content
    /// pane, recorded at render so the scroll keys can clamp.
    pub(crate) last_first_load_height: u16,
    pub(crate) last_first_load_lines: u16,
    /// Visible height and total wrapped-row count of the error dialogs' message
    /// pane, recorded at render so the scroll keys can clamp.
    pub(crate) last_error_dialog_height: u16,
    pub(crate) last_error_dialog_lines: u16,
    /// The startup gate's plan, held while the release-notes fetch is out;
    /// `None` once consumed.
    pub(crate) pending_first_load: Option<dux_core::first_load::FirstLoadPlan>,
    /// The delete-agent dialog's pending unpushed-commit count, one-shot.
    pub(crate) unpushed_count_rx: Option<mpsc::Receiver<BranchOfferAnswer>>,
    /// The delete-agent dialog's pending file count for a folder dux created,
    /// and another agent using it, tagged with the agent asked for.
    pub(crate) folder_files_rx: Option<mpsc::Receiver<FolderFilesAnswer>>,
    /// The Delete Project dialog's uncommitted-file counter; dropping it stops
    /// the count.
    pub(crate) project_worktree_files: Option<ProjectWorktreeFilesJob>,
    /// What git said the open Delete Project dialog's delete does with each
    /// worktree and the branches that go with them.
    pub(crate) project_delete_worktrees: Option<ProjectDeleteLook>,
    /// The Delete Project dialog's pending look at git, one-shot.
    pub(crate) project_delete_worktrees_rx: Option<mpsc::Receiver<ProjectDeleteLook>>,
    /// The project and question the last look at git was asked for, so the
    /// dialog asks again when its agents or their own deletes change.
    pub(crate) project_delete_asked: Option<(String, ProjectDeleteQuestion)>,
    /// Why the last look at git for the Delete Project dialog ended without an
    /// answer; the dialog offers to ask again.
    pub(crate) project_delete_failed: Option<String>,
    /// The rename dialog's pending "was this branch pushed?" answer, one-shot.
    pub(crate) rename_pushed_rx:
        Option<mpsc::Receiver<(String, Result<bool, dux_core::prose::Prose>)>>,
    /// The pull-request clone form's pending folder check, one-shot.
    pub(crate) pr_clone_check_rx: Option<mpsc::Receiver<PrCloneFolderAnswer>>,
    /// The New Agent prompt's count of the project checkout's uncommitted files,
    /// tagged with the checkout counted, one-shot.
    pub(crate) uncommitted_files_rx: Option<mpsc::Receiver<(String, Option<u32>)>>,
    /// Blocking work a key asked for, running on workers.
    pub(crate) ui_jobs: ui_jobs::UiJobs,
    /// The folder browser's path-completion lookup still out.
    pub(crate) path_completion: PathCompletion,
    /// Which folder browser is open, and the add-project check it has out.
    pub(crate) browser_add: BrowserAdd,
    /// The themes the open theme picker previews, read when it opened.
    pub(crate) theme_previews: Option<ThemePreviews>,
    /// The diff wrap a worker is doing for the diff, width and gutter asked for.
    pub(crate) diff_wrap_ask: Option<DiffWrapAsk>,
    /// The pull request clone this surface last started, until a question about
    /// it arrives or a bound passes.
    pub(crate) pr_clone_awaiting: Option<PrCloneAwaiting>,
    /// Payload channel for the in-flight release-notes worker; `Some` means a
    /// fetch is in flight, which stops a second one from starting.
    pub(crate) notes_fetch_rx: Option<mpsc::Receiver<NotesFetched>>,
    /// The status key the in-flight release-notes fetch shows its busy under, so
    /// a worker that dies without answering takes that busy down with it.
    pub(crate) notes_fetch_key: Option<String>,
    /// The GitHub API base the release-notes fetch asks.
    pub(crate) release_notes_api_base: &'static str,
    /// Notes that arrived while another modal was open, parked because
    /// `PromptState` is a single slot, and re-offered once it is free.
    pub(crate) deferred_first_load_notes: Option<Box<dux_core::release_notes::ReleaseNotes>>,
    /// Whether someone is explicitly waiting on the in-flight release-notes
    /// fetch; shared with its worker, so an explicit request fails loudly.
    pub(crate) notes_fetch_explicit_request: Arc<AtomicBool>,
    pub(crate) fullscreen_overlay: FullscreenOverlay,
    pub(crate) startup_log_viewer: Option<StartupLogViewer>,
    /// The server log, full-screen while `Some`: it takes every key and the whole
    /// frame until it closes.
    pub(crate) server_log_viewer: Option<crate::server_screen::ServerLogViewer>,
    pub(crate) status: KeyedStatusController,
    /// The generation of the missing-project warning this App last wrote to the
    /// shared status slot, so it retires only its own message.
    pub(crate) missing_project_warning_gen: Option<dux_core::statusline::Generation>,
    /// The palette's own "opened" hint, so clearing the line clears what was
    /// there before the palette opened.
    pub(crate) palette_hint_gen: Option<dux_core::statusline::Generation>,
    /// What was on the status line when the palette last opened.
    pub(crate) palette_opened_over: PaletteOpenedOver,
    pub(crate) prompt: PromptState,
    /// The newest settle heard for each worktree and project, so a question
    /// that reaches this surface after the settle that closes it never opens.
    pub(crate) heard_stop_programs_settles:
        HashMap<dux_core::folder_programs::Settled, dux_core::folder_programs::Settle>,
    pub(crate) input_target: InputTarget,
    pub(crate) session_surface: SessionSurface,
    pub(crate) clipboard: Clipboard,
    pub(crate) active_terminal_id: Option<String>,
    /// Which tab is focused in the center pane, per session; a missing entry
    /// resolves to the session's slot tab. Pruned when a session is torn down.
    pub(crate) focused_tabs: HashMap<String, String>,
    /// Passthrough bytes not yet written because a tick's forward exceeded
    /// [`HOST_FORWARD_MAX_PER_TICK`], carried to the next tick.
    pub(crate) host_forward_carry: Vec<u8>,
    /// When the last host-forward write error was logged, so a broken stdout logs
    /// at most once per [`HOST_FORWARD_ERROR_LOG_INTERVAL`].
    pub(crate) host_forward_error_logged_at: Option<Instant>,
    /// Click regions for the agent tab strip (`tab_id`, cell rect), rebuilt each
    /// frame while the strip is drawn; kept out of `MouseLayoutState`, which is `Copy`.
    pub(crate) agent_tab_regions: Vec<(String, Rect)>,
    /// The geometry last sent to each pty, keyed by pty id, so a frame that draws
    /// more than one part resizes each child once.
    pub(crate) pty_sizes: HashMap<String, (u16, u16)>,
    /// Which pty each center part drew last frame. The resize dedupe is keyed by
    /// target as well as size, or a switch would keep stale geometry.
    pub(crate) part_targets: PartTargets,
    /// A row this surface must take over, armed by the take-over action and
    /// consumed by the next resize of any pty in it.
    pub(crate) pending_pty_takeover: Option<dux_core::pty_owners::RowKey>,
    /// The selected agent row's take-over card, asked once per pass.
    pub(crate) row_card_memo: row_card::RowCardMemo,
    /// The row the card covers (an agent's id, or `terminal:` and a project or
    /// standalone terminal's id) and the view held while it does.
    pub(crate) held_row_view: Option<(String, row_card::RowView)>,
    /// The last resize this surface was refused (pty id, rows, cols), so the
    /// refusal is logged when it is news rather than every frame.
    pub(crate) last_refused_pty_resize: Option<(String, u16, u16)>,
    /// PTYs this surface launched and has not yet claimed, keyed by pty id: the
    /// launch claims the child, so a browser-launched pty stays free.
    pub(crate) tui_launched_ptys: std::collections::HashSet<String>,
    /// The pull-request create this surface dispatched, under the key of the
    /// busy status the engine gave it, so its refusal reopens the name prompt.
    pub(crate) pull_request_create: Option<(String, CreateAgentRequest)>,
    /// The standalone create this surface dispatched, until its final: a
    /// refusal reopens the name step with what was typed.
    pub(crate) standalone_create: Option<StandaloneCreate>,
    /// Refused standalone creates whose name steps wait for the open dialog to
    /// close; the newest reopens first.
    pub(crate) standalone_refused: Vec<HeldStandaloneRefusal>,
    /// What the clone form held when it last started a clone, until that clone
    /// succeeds or another submit replaces it.
    pub(crate) clone_draft: Option<CloneDraft>,
    /// The macro list's version as the editor last saw it; a save is refused once
    /// the list has moved on since.
    pub(crate) macro_editor_version: Option<String>,
    /// The terminal surfaces the user has put into scroll mode. Not derivable
    /// from `offset > 0`: reset escapes drop the offset to 0 mid-history.
    pub(crate) scroll_mode: std::collections::HashSet<String>,
    pub(crate) last_diff_height: u16,
    pub(crate) last_diff_visual_lines: usize,
    /// The diff's wrapped rows, kept so a frame draws its viewport instead of
    /// re-wrapping the whole file. See [`DiffRowCache`].
    pub(crate) diff_rows: Option<DiffRowCache>,
    pub(crate) theme: Theme,
    pub(crate) tick_count: u64,
    /// Wall-clock reference for time-based animations, so speed does not depend
    /// on how fast the event loop runs.
    pub(crate) start_time: Instant,
    /// The one-shot "this modal is refusing to close" cue; see [`RefusalBlink`].
    pub(crate) refusal_blink: Option<RefusalBlink>,
    /// The filter query under which the user explicitly collapsed a search-
    /// expanded Inactive tail; it expires when the query changes.
    pub(crate) inactive_search_dismissed: Option<String>,
    pub(crate) left_items_cache: Vec<LeftItem>,
    /// Whether the live search left the list in its usual order. Reordering is
    /// refused while it is rearranged, since a move would use an order not on screen.
    pub(crate) left_search_order: ListSearchOrder,
    pub(crate) mouse_layout: MouseLayoutState,
    pub(crate) overlay_layout: OverlayMouseLayoutState,
    pub(crate) mouse_drag: Option<DraggedDivider>,
    /// The split share when the dock divider was grabbed, which a drag the
    /// take-over card cuts off gives back.
    pub(crate) dock_drag_began_pct: u16,
    /// The live drag-to-reorder gesture over a sidebar row, or `None`.
    pub(crate) row_drag: Option<RowDragState>,
    /// The live drag-to-reorder gesture over a tab-strip pill, or `None`.
    pub(crate) tab_drag: Option<TabDragState>,
    /// The selected agent's strip as it was last drawn, so a tab another screen
    /// closed still has its neighbours written down here.
    pub(crate) last_tab_strip: Option<DrawnTabStrip>,
    /// A forwarded button held from press to release: its SGR code (0 left, 1
    /// middle, 2 right), so motion and release reach a mouse-aware child.
    pub(crate) center_mouse_forward: Option<u16>,
    pub(crate) last_mouse_click: Option<RecentMouseClick>,
    /// An in-flight modal-button press, cleared on release, any keystroke or a
    /// modal close; the button fires only when the cursor is still inside.
    pub(crate) pressed_button: Option<components::PressedButton>,
    /// The take-over card's own press: the card is not a modal, so its button
    /// lives on the mouse events the modal press machinery wipes.
    pub(crate) takeover_press: Option<components::PressedButton>,
    /// The dormant-tab card's own press, kept apart from `pressed_button` for the
    /// same reason as `takeover_press`.
    pub(crate) dormant_tab_press: Option<components::PressedButton>,
    /// Which of the stopped tab's card's buttons has focus, by its place.
    pub(crate) dormant_card_focus: dormant_card::DormantCardFocus,
    pub(crate) interactive_patterns: InteractiveBytePatterns,
    pub(crate) raw_input_parser: crate::raw_input::RawInputParser,
    /// What dux has read from its terminal and no reader has taken yet.
    pub(crate) terminal_input: crate::terminal_input::TerminalInput,
    pub(crate) terminal_reading: TerminalReading,
    /// The input debugger's own raw reader, apart from the forwarding path's.
    pub(crate) debug_raw_input: debug_input::DebugRawInput,
    pub(crate) raw_input_buf: Vec<u8>,
    /// The pty the forwarding reader's state was read for, or none when that
    /// reader did not take the last poll's input.
    pub(crate) forwarding_reader_pty: Option<String>,
    /// Whether the forwarding reader read input while its program was loading.
    pub(crate) raw_input_read_while_loading: bool,
    /// The reader that took the last poll's input.
    pub(crate) last_input_reader: RunInputReader,
    /// The rest of a paste whose reader ended first, dropped as it arrives.
    pub(crate) paste_remainder: Option<CutPaste>,
    /// Where the windowed interface's keys went when the last poll ended.
    pub(crate) keys_went_to: Option<KeyDestination>,
    /// Host terminal-window focus from DEC mode 1004 reports; fails open until
    /// the first focus event of the run.
    pub(crate) terminal_focus: crate::focus::TerminalFocus,
    pub(crate) macro_bar: Option<MacroBarState>,
    pub(crate) sigwinch_flag: Arc<AtomicBool>,
    /// Registration id for the SIGWINCH handler, unregistered on the TUI→server
    /// flip so repeated flips do not accumulate orphaned registrations.
    pub(crate) sigwinch_sig_id: Option<signal_hook::SigId>,
    /// Readable once a resize lands, so a wait for input ends at once.
    pub(crate) resize_wake: Option<crate::resize_wake::ResizeWake>,
    /// Set by the shutdown-signal handlers so the run loop can wind agents down
    /// gracefully instead of letting `PtyClient::drop` hard-kill them.
    pub(crate) shutdown_flag: Arc<AtomicBool>,
    /// Registration ids for the shutdown-signal handlers, unregistered in
    /// `into_engine` so they do not fire alongside the server's own.
    pub(crate) shutdown_sig_ids: Vec<signal_hook::SigId>,
    /// The run loop's draw gate: poll cadence and draw cadence are separate
    /// questions (see [`redraw`]).
    pub(crate) redraw: RedrawGate,
    pub(crate) welcome_tip_index: usize,
    /// The left-pane selection index when the logo last rendered a tip.
    pub(crate) welcome_tip_selection: usize,
    /// Cached syntax highlighting resources shared across diff computations,
    /// by `Arc` because every computation runs on a worker thread.
    pub(crate) syntax_cache: Arc<SyntaxCache>,
    /// The in-flight diff computation: one slot, so a new request supersedes the
    /// old one rather than queueing behind it.
    pub(crate) pending_diff: Option<PendingDiff>,
    /// Expanded folders in the changes pane and the work in flight for them.
    pub(crate) changes_tree: ChangesTreeState,
    /// Monotonic request counter, stamped into every [`crate::diff::DiffRequestKey`]
    /// so two requests that agree on file and settings are still told apart.
    pub(crate) diff_request_seq: u64,
    /// Each center part's grid as last snapshotted, one per part, so drawing more
    /// than one terminal in a frame rebuilds no buffer twice.
    pub(crate) part_snapshots: PartSnapshots,
    /// Active text selection in the terminal viewport, if any.
    pub(crate) terminal_selection: Option<TerminalSelection>,
    /// A press dux took an interest in, awaiting the release that acts on it.
    pub(crate) pending_link_click: Option<PendingLinkClick>,
    /// The pull-request banner band a press claimed, so a release opens only
    /// while that same band is still on screen.
    pub(crate) pending_pr_banner_press: Option<Rect>,
    /// Which pull request each agent's band shows, by key, once the user stepped
    /// with the next-pull-request key. Display only.
    pub(crate) pr_cursors: HashMap<String, crate::model::PrKey>,
    /// When and where the last link was opened, so the second click of a double
    /// click over a URL does not open it again.
    pub(crate) last_link_open: Option<(Instant, u16, u16)>,
    /// How this surface opens an address; injected in tests.
    pub(crate) url_opener: UrlOpener,
    /// Active text selection in the startup command log output pane, if any.
    pub(crate) startup_log_selection: Option<TerminalSelection>,
    /// The wrapped log row that row 0 of `startup_log_selection` names: a
    /// selection's rows are `u16`, and a log can run past that many rows.
    pub(crate) startup_log_selection_base: u32,
    /// When set, the run loop exits with [`RunExit::FlipToServer`], handing the
    /// pre-bound listeners and their URLs to the web server in the same process.
    pub(crate) pending_server_flip: Option<PendingServerFlip>,
    /// The terminals the frame being drawn shows, in the attachment registry's
    /// terms; filled while a frame renders.
    pub(crate) drawn_ptys: Vec<dux_core::attachments::Target>,
    /// What this surface last published to the attachment registry, with its
    /// ownership seat then, so an unchanged frame publishes nothing.
    pub(crate) published_ptys: Option<(Vec<dux_core::attachments::Target>, Option<u64>)>,
    /// The background web server, when one is installed: opaque because this
    /// crate depends only on `dux-core`, and `None` short-circuits every call.
    pub(crate) companion: Option<Box<dyn dux_core::background_serve::BackgroundServeCompanion>>,
    /// What each row of `left_items_cache` is, by identity, so every rebuild
    /// finds the cursor's row again by id.
    pub(crate) left_rows: Vec<LeftRow>,
    /// Tabs whose last launch this surface started and that may still fall back
    /// to a fresh start.
    pub(crate) tui_fallback_tabs: std::collections::HashSet<String>,
    /// The background-server start in flight, from dispatch until its result
    /// lands. `Option` because the pre-flight is guarded, so there is only one.
    pub(crate) pending_background_server_start: Option<PendingBackgroundServerStart>,
    /// The keyed status op for a live `[server] tailscale` change, until its
    /// outcome lands; at most one is open because the serve loop answers each.
    pub(crate) pending_tailscale_mode_op:
        Option<dux_core::engine::HandlerStatusOp<dux_core::config::TailscaleModeOutcome>>,
    /// Where the answer to the open Tailscale mode request can still come from.
    pub(crate) tailscale_answer_from: TailscaleAnswerFrom,
    /// Listener changes a config reload set off that are still running.
    pub(crate) reload_listener_changes: background_server::ReloadListenerChanges,
    /// In-flight project-persistence status ops, keyed by their op id; the
    /// completion handler decides the final.
    pub(crate) pending_persist_ops:
        HashMap<String, dux_core::engine::HandlerStatusOp<PersistFinalOutcome>>,
    /// In-flight worktree-picker load ops, keyed by their op id; the completion
    /// handler decides the final from whether the picker is still open.
    pub(crate) pending_worktree_ops:
        HashMap<String, dux_core::engine::HandlerStatusOp<WorktreesFinalOutcome>>,
    /// In-flight PR-lookup status ops, keyed by their op id; both outcomes clear
    /// the keyed busy, and the visible final comes from the downstream path.
    pub(crate) pending_pr_lookup_ops:
        HashMap<String, dux_core::engine::HandlerStatusOp<PrLookupFinalOutcome>>,
    /// The lookup this screen awaits, if a later lookup or a lookup by link has
    /// not replaced it: an answer to any other lookup this screen started
    /// belongs to a question the user is no longer asking.
    pub(crate) pending_pr_lookup_op: PrLookupWait,
    /// The pull-request reference the user typed, held across a trip through the
    /// project chooser so the chosen project can be handed to the lookup.
    pub(crate) pending_pr_reference: Option<String>,
    /// The id of the one reference resolution this screen waits for. A reply
    /// acts only while its id is current, since a resolution cannot be recalled.
    pub(crate) pending_pr_reference_op: Option<String>,
    /// Every `(project id, reference)` handed to the pull request lookup, so a
    /// test can see what was dispatched without a live `gh`.
    #[cfg(test)]
    pub(crate) dispatched_pr_lookups: Vec<(String, String)>,
    /// In-flight async worktree-deletion status ops, keyed by session id, the
    /// handle its completion event carries.
    pub(crate) pending_delete_ops:
        HashMap<String, dux_core::engine::HandlerStatusOp<TuiDeleteOutcome>>,
    /// In-flight reconnect and fresh-restart status ops, keyed by session id;
    /// create launches ride the engine's own create op instead.
    pub(crate) pending_reconnect_ops:
        HashMap<String, dux_core::engine::HandlerStatusOp<dux_core::engine::LaunchOutcome>>,
    /// In-flight checkout and branch-inspection status ops, keyed by op id; each
    /// resolves to a clear, and the visible final comes from elsewhere.
    pub(crate) pending_checkout_inspect_ops:
        HashMap<String, dux_core::engine::HandlerStatusOp<TuiCheckoutInspectOutcome>>,
    /// The one in-flight `refresh-changes` command; a second invocation replaces
    /// it, and the older answer then resolves nothing.
    pub(crate) pending_changed_files_refresh: Option<PendingChangedFilesRefresh>,
    /// In-flight server-flip status op: a flip is terminal and guarded, so only
    /// one can be in flight.
    pub(crate) pending_server_flip_op:
        Option<dux_core::engine::HandlerStatusOp<TuiServerFlipOutcome>>,
    /// In-flight config-reload status op; a reload is terminal, so an `Option`
    /// suffices.
    pub(crate) pending_config_reload_op:
        Option<dux_core::engine::HandlerStatusOp<TuiConfigReloadOutcome>>,
    /// Whether the reload running now was asked for by an apply whose reload worker
    /// could not build the project list, so a second failure asks for no third.
    pub(crate) project_list_reload: ProjectListReload,
    /// The Change base branch picker's in-flight branch listing, if any.
    pub(crate) pending_branch_listing: Option<PendingBranchListing>,
    /// The live agent-list filter: `Some` while filter mode is active. This is a
    /// display filter only; it never mutates sessions or persists.
    pub(crate) agent_filter: Option<TextInput>,
    /// Test builds only: scratch directories removed when the app drops, declared
    /// last so they drop after fields still holding files inside them.
    #[cfg(test)]
    pub(crate) test_scratch_dirs: dux_core::test_scratch::ScratchDirs,
    pub(crate) panes: PaneFlags,
    pub(crate) inactive_tail: InactiveTailState,
    pub(crate) raw_paste: RawPaste,
    pub(crate) welcome_logo: WelcomeLogo,
    pub(crate) view_prefs: ViewPrefs,
    pub(crate) serving: ServingFlags,
    pub(crate) left_list: LeftRowsState,
    pub(crate) notes: OneShotNotes,
}

/// Handler-resolved outcome for the server-flip op: only the two
/// terminal-with-message cases, since plain success keeps the spinner.
pub(crate) enum TuiServerFlipOutcome {
    /// Pre-flight succeeded with a non-fatal warning (for example Tailscale not
    /// detected, serving loopback-only).
    Warned(String),
    /// Pre-flight failed.
    Failed(String),
}

/// A background-server start whose bind pre-flight is still running. The trigger
/// travels with the op so they cannot disagree about which start they are.
pub(crate) struct PendingBackgroundServerStart {
    pub(crate) op: dux_core::engine::HandlerStatusOp<BackgroundServerOutcome>,
    pub(crate) trigger: BackgroundServerStart,
    /// The settings the bind in flight was made with, so a landing bind the
    /// config has since moved past is made again rather than served.
    pub(crate) bound_with: BackgroundBindSettings,
}

/// Where the answer to an open Tailscale mode request can still come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TailscaleAnswerFrom {
    /// The serve it was asked of, which is still up.
    Serve,
    /// Only the worker lane: the serve retired with the request queued, so any
    /// answer it gave is already there.
    RetiredServesLane,
}

/// The settings a background-server bind pre-flight reads when it is spawned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BackgroundBindSettings {
    pub(crate) port: u16,
    pub(crate) tailscale: dux_core::config::TailscaleMode,
}

/// Handler-resolved outcome for a background-server start; every arm is terminal,
/// unlike the flip's.
pub(crate) enum BackgroundServerOutcome {
    /// Serving, on these addresses.
    Serving {
        urls: Vec<String>,
        /// A non-fatal degradation from the pre-flight (Tailscale not detected,
        /// or its port taken), so the user learns serving is loopback-only.
        warning: Option<String>,
    },
    /// Nothing is serving and the TUI is untouched.
    Failed(String),
    /// The start was abandoned while its pre-flight ran; the bound addresses are
    /// released and nothing was written to config.
    Cancelled,
}

/// Handler-resolved outcome for the config-reload op.
pub(crate) enum TuiConfigReloadOutcome {
    /// The reloaded config applied cleanly.
    Applied,
    /// Validation passed but applying the config failed.
    ApplyFailed(String),
    /// Validation failed; the reload-failed modal is opened.
    ValidationFailed,
}

/// Handler-resolved outcome for a checkout or branch-inspection op: it only
/// dismisses its keyed busy, since every visible final is authored elsewhere.
pub(crate) enum TuiCheckoutInspectOutcome {
    Done,
}

/// The one in-flight `refresh-changes` command. Its `worktree` tells this
/// refresh's answer apart from any other `ChangedFilesReady`.
pub(crate) struct PendingChangedFilesRefresh {
    pub key: String,
    pub label: String,
    pub worktree: PathBuf,
    pub voice: ChangedFilesReadVoice,
    /// When the busy is still owed to the status line, and from when; `None`
    /// once shown.
    pub announce_at: Option<Instant>,
}

/// How a changed-files read announces itself on the TUI's one status line.
pub(crate) enum ChangedFilesReadVoice {
    /// The `refresh-changes` command: a busy straight away and the counts when
    /// the read lands.
    Spoken,
    /// A selection move: silent unless the read outlasts
    /// [`SLOW_CHANGED_FILES_READ`], and then only a spinner.
    QuietUnlessSlow,
}

/// The one busy wording for a changed-files read, shared by the command's
/// immediate spinner and the selection's late one.
fn changed_files_read_busy(label: &str) -> dux_core::status_text::StatusText {
    dux_core::status_text!["Reading changed files for ", q(label), "\u{2026}"]
}

/// A project's display name: the trimmed name the user gave, or the folder's
/// own name when that is empty, or "project" for a path with no last part.
pub(crate) fn project_display_name(name: &str, path: &str) -> String {
    if name.trim().is_empty() {
        PathBuf::from(path)
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("project")
            .to_string()
    } else {
        name.trim().to_string()
    }
}

/// How long a selection-driven changed-files read may take before the status
/// line explains the empty pane.
pub(crate) const SLOW_CHANGED_FILES_READ: Duration = Duration::from_millis(300);

/// The in-flight diff computation: its request, answer channel, and whether the
/// status line still owes the user a spinner.
pub(crate) struct PendingDiff {
    pub key: crate::diff::DiffRequestKey,
    pub rx: mpsc::Receiver<crate::diff::DiffAnswer>,
    /// The file the diff is for, for the status messages.
    pub label: String,
    /// Where the pane was scrolled to when the request went out, restored when
    /// the answer lands so a re-render does not jump to the top.
    pub scroll: usize,
    /// When the busy is still owed to the status line, and from when. `None`
    /// once it has been shown.
    pub announce_at: Option<Instant>,
}

/// The status key every diff computation shares: one slot, so a new request
/// retires the previous spinner instead of leaving two open.
pub(crate) const DIFF_STATUS_KEY: &str = "diff-file";

/// Which folded folders the changes pane has expanded, and the work in flight
/// for them. See `changes_tree` for the behavior.
#[derive(Default)]
pub(crate) struct ChangesTreeState {
    /// Expanded folders per agent, keyed by session id. Kept in memory only:
    /// it is a view preference for this run, not state worth persisting.
    pub(crate) by_session: HashMap<String, AgentChangesTree>,
    /// Folder listings on their way back from a worker.
    pub(crate) pending_listings: Vec<PendingFolderListing>,
    /// Stage, unstage and delete operations on whole folders, in flight.
    pub(crate) pending_ops: Vec<PendingFolderOp>,
    /// Permanent deletes of files, folders, or links in a plain folder, in flight.
    pub(crate) pending_plain_discards: Vec<PendingPlainDiscard>,
    /// Stamped into every listing request so a superseded answer is dropped.
    pub(crate) listing_seq: u64,
    /// Which listing raised the busy now on each listing status key; listings of
    /// one folder share a key, so only the owner may finish it.
    pub(crate) listing_status_owner: HashMap<String, u64>,
    /// Bumped by every change to an expanded folder's entry, so the cached row
    /// layout below knows to rebuild.
    pub(crate) generation: u64,
    /// The row layout of each half of the pane while folders are expanded,
    /// rebuilt only when the lists, the expansions or the agent change.
    pub(crate) rows_cache: std::cell::RefCell<HashMap<git::ChangesSide, changes_tree::RowsLayout>>,
    /// The agent whose changed-files lists the engine holds, or `None` mid-switch;
    /// expanded folders are reconciled only against lists that are really its own.
    pub(crate) lists_for: Option<String>,
}

/// One agent's expanded folders, per half of the changes pane, keyed by the
/// folder's worktree-relative path.
#[derive(Default)]
pub(crate) struct AgentChangesTree {
    pub(crate) expanded: HashMap<git::ChangesSide, HashMap<String, FolderListing>>,
}

/// What an expanded folder's row showed when its last listing was requested,
/// so a subsequent refresh knows whether to re-list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExpandedFolderSeen {
    /// A git-folded directory: re-listed whenever git's recursive count moves.
    Git(dux_core::model::FolderContents),
    /// A plain-folder lazy directory: re-listed on every changed-files refresh
    /// revision so edits inside open folders show up without recursive upfront scans.
    Plain { revision: u64 },
}

/// What the pane knows about one expanded folder's contents.
pub(crate) struct FolderListing {
    /// The last listing that arrived, kept on screen while a newer one loads.
    pub(crate) children: Option<Vec<ChangedFile>>,
    /// The request whose answer this entry is waiting for, if any.
    pub(crate) pending_seq: Option<u64>,
    /// Why the last listing failed, shown in place of the contents.
    pub(crate) error: Option<String>,
    /// What the folder's row said it held when listing was asked for, so a later
    /// read can tell it changed and list it again.
    pub(crate) seen: ExpandedFolderSeen,
}

/// A folder listing a worker is producing.
pub(crate) struct PendingFolderListing {
    pub(crate) session_id: String,
    pub(crate) side: git::ChangesSide,
    pub(crate) dir: String,
    pub(crate) seq: u64,
    /// The keyed busy this listing owes a final to, or `None` for a quiet refresh.
    pub(crate) status_key: Option<String>,
    pub(crate) rx: mpsc::Receiver<Result<Vec<ChangedFile>, String>>,
}

/// A whole-folder git operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderOp {
    Stage,
    Unstage,
    Delete,
}

/// A whole-folder operation a worker is running.
pub(crate) struct PendingFolderOp {
    pub(crate) session_id: String,
    pub(crate) op: FolderOp,
    /// The folder as the status line names it, trailing slash included.
    pub(crate) label: String,
    /// How many files it stands for, in words, for the status line.
    pub(crate) count_words: String,
    /// The folder is a repository of its own, deleted whole with its history.
    pub(crate) repository: bool,
    pub(crate) status_key: String,
    /// What the operation did, or why it could not.
    pub(crate) rx: mpsc::Receiver<anyhow::Result<FolderOpDone>>,
}

/// A permanent plain-folder discard running on a worker thread.
pub(crate) struct PendingPlainDiscard {
    pub(crate) session_id: String,
    /// The entry as the status line names it (trailing slash for folders).
    pub(crate) label: String,
    pub(crate) status_key: String,
    pub(crate) rx: mpsc::Receiver<Result<(), dux_core::status_text::StatusText>>,
}

/// What a finished folder operation did: a stage says what it left out, a delete
/// how many files actually went.
#[derive(Debug, Default)]
pub(crate) struct FolderOpDone {
    pub(crate) report: git::StageReport,
    pub(crate) deleted_files: usize,
}

/// How long a diff may take before the status line explains the empty pane; the
/// same judgement, and number, as [`SLOW_CHANGED_FILES_READ`].
pub(crate) const SLOW_DIFF_READ: Duration = Duration::from_millis(300);

/// The one busy wording for a diff computation.
fn diff_read_busy(label: &str) -> dux_core::status_text::StatusText {
    dux_core::status_text!["Computing the diff for ", q(label), "\u{2026}"]
}

/// Handler-computed outcome for an async worktree-deletion op: the completion
/// event knows whether git succeeded, the handler whether the session remains.
pub(crate) enum TuiDeleteOutcome {
    /// Git removal succeeded and the session record is still present.
    SucceededPresent {
        branches: dux_core::engine::RemovedBranches,
    },
    /// Git removal succeeded but the session was already removed another way; the
    /// flag shows the "finished" line only while our busy still shows.
    SucceededGone { our_busy_still_showing: bool },
    /// Git removal failed and the session record is still present, so the message
    /// can name the agent.
    FailedNamed {
        message: dux_core::status_text::StatusText,
    },
    /// Git removal failed and the session was already gone, so it cannot.
    FailedBare {
        message: dux_core::status_text::StatusText,
    },
    /// The worktree was kept: another worktree is inside it, it is not the one dux made, or
    /// its folder is not there.
    Kept {
        reason: dux_core::status_text::StatusText,
        said: dux_core::engine::KeptSaid,
    },
}

/// Handler-resolved outcome for a PR-lookup op; both arms only dismiss the keyed
/// busy, because the visible message comes from downstream.
pub(crate) enum PrLookupFinalOutcome {
    /// The lookup resolved and the name prompt opens.
    HandedOff,
    /// The lookup failed; the engine already emitted the error.
    Failed,
}

/// Which lookup this screen is waiting on, so an answer can tell whether it is
/// still the one the user wants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PrLookupWait {
    /// This screen awaits no lookup of its own: a lookup another surface
    /// started still opens its prompt, and one this screen started does not.
    Nothing,
    /// The lookup with this op id is the one this screen started last.
    ThisScreen(String),
}

/// Handler-computed outcome for a worktree-picker load op: the final depends on
/// whether the picker is still open, a fact the worker never sees.
pub(crate) enum WorktreesFinalOutcome {
    /// The picker is still open and the worktrees loaded successfully.
    Loaded,
    /// The picker is still open but the load failed; carries the error.
    Failed(String),
    /// The picker was dismissed or switched before its worktrees loaded, so
    /// nothing consumed the result. Dismiss the busy with no message.
    Dismissed,
}

/// Handler-computed outcome for a project-persistence op: the worker writes only
/// SQLite, and the handler then runs the fallible config write.
pub(crate) enum PersistFinalOutcome {
    /// SQLite write succeeded and the post-worker config.toml write succeeded.
    Saved,
    /// The SQLite write itself failed; carries the formatted error.
    DbFailed(String),
    /// SQLite succeeded but the post-worker config.toml write failed; carries
    /// the formatted error.
    ConfigWriteFailed(String),
    /// SQLite succeeded and the config.toml write is still running; its own
    /// busy follows it.
    StillWriting,
}

/// A flip whose pre-flight succeeded, waiting for the run loop to hand it over.
pub(crate) struct PendingServerFlip {
    pub(crate) listeners: Vec<std::net::TcpListener>,
    pub(crate) urls: Vec<String>,
    /// What the pre-flight learned, so the flip's log opens with the same lines
    /// `dux server` prints.
    pub(crate) startup: dux_core::serve_log::StartupNotes,
}

/// How [`App::run`] returned: a plain quit, or a request to flip the current
/// process into the web server while keeping the live agents running.
pub(crate) enum RunExit {
    Quit,
    FlipToServer {
        listeners: Vec<std::net::TcpListener>,
        urls: Vec<String>,
        startup: dux_core::serve_log::StartupNotes,
    },
}

/// Whether the shared App constructor should relaunch prior sessions: first boot
/// restores them, and a resume after the web server stops does not.
enum SessionRestore {
    Restore,
    Skip,
}

/// Signal wiring handed to `App::assemble`: the flags the run loop polls and the
/// registration ids, unregistered in `into_engine`.
struct SignalHandles {
    sigwinch_flag: Arc<AtomicBool>,
    sigwinch_sig_id: Option<signal_hook::SigId>,
    resize_wake: Option<crate::resize_wake::ResizeWake>,
    shutdown_flag: Arc<AtomicBool>,
    shutdown_sig_ids: Vec<signal_hook::SigId>,
}

/// Register the SIGWINCH and shutdown handlers (SIGTERM/SIGINT/SIGHUP): each only
/// sets its atomic flag, and the run loop polls both. Ctrl-c in raw mode is a key.
fn register_signal_handles() -> Result<SignalHandles> {
    register_signal_handles_with(crate::resize_wake::ResizeWake::register)
}

/// [`register_signal_handles`] with the resize wake `wake` makes; without
/// one, a resize ends no wait for input early.
fn register_signal_handles_with(
    wake: impl FnOnce() -> std::io::Result<crate::resize_wake::ResizeWake>,
) -> Result<SignalHandles> {
    let sigwinch_flag = Arc::new(AtomicBool::new(false));
    let sigwinch_sig_id =
        signal_hook::flag::register(signal_hook::consts::SIGWINCH, Arc::clone(&sigwinch_flag))?;
    let resize_wake = wake()
        .inspect_err(|err| {
            logger::warn(&format!(
                "could not watch for window resizes ({err}), so a resize is noticed when the \
                 wait for input next times out"
            ));
        })
        .ok();

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let mut shutdown_sig_ids = Vec::new();
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        shutdown_sig_ids.push(signal_hook::flag::register(
            signal,
            Arc::clone(&shutdown_flag),
        )?);
    }

    Ok(SignalHandles {
        sigwinch_flag,
        sigwinch_sig_id: Some(sigwinch_sig_id),
        resize_wake,
        shutdown_flag,
        shutdown_sig_ids,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusPane {
    Left,
    Center,
    Files,
}

impl FocusPane {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Left => Self::Center,
            Self::Center => Self::Files,
            Self::Files => Self::Left,
        }
    }

    pub(crate) fn previous(self) -> Self {
        match self {
            Self::Left => Self::Files,
            Self::Center => Self::Left,
            Self::Files => Self::Center,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RightSection {
    Unstaged,
    Staged,
    CommitInput,
}

impl RightSection {
    /// Returns the next section, or `None` to exit the pane: Unstaged → Staged →
    /// `CommitInput`.
    pub(crate) fn next(self, staged: StagedFiles) -> Option<Self> {
        match self {
            Self::Unstaged if (staged == StagedFiles::Present) => Some(Self::Staged),
            Self::Unstaged | Self::CommitInput => None,
            Self::Staged => Some(Self::CommitInput),
        }
    }

    /// Returns the previous section, or `None` to exit the pane.
    pub(crate) fn previous(self) -> Option<Self> {
        match self {
            Self::CommitInput => Some(Self::Staged),
            Self::Staged => Some(Self::Unstaged),
            Self::Unstaged => None,
        }
    }

    /// First section when entering the pane (always Changes/Unstaged on top).
    pub(crate) fn first() -> Self {
        Self::Unstaged
    }

    pub(crate) fn last(staged: StagedFiles) -> Self {
        if staged == StagedFiles::Present {
            Self::CommitInput
        } else {
            Self::Unstaged
        }
    }
}

/// Whether finishing an agent delete puts its outcome on the status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeleteReport {
    /// Say what the delete did.
    Announce,
    /// Say nothing; whoever asked reports the outcome itself.
    Quiet,
}

/// How a launched agent's pane should land once its child is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchView {
    /// Fullscreen, with keys going to the agent.
    Fullscreen,
    /// The windowed (minimized) typeable pane.
    Minimized,
}

/// What activating an agent does when the tab it lands on is not running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnDormant {
    /// Start the tab.
    Launch,
    /// Leave it stopped and only leave interactive mode.
    Leave,
}

/// One terminal part of the center pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CenterPart {
    /// The agent: its focused tab.
    Main,
    /// A terminal: the agent's dock terminal below it, or the terminal of a
    /// project or standalone terminal row, which is drawn alone.
    Dock,
}

/// How the center pane shares itself between an agent and its terminal dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DockLayout {
    /// The agent alone; the dock is not drawn.
    Agent,
    /// The agent on top and the dock below, at `[ui] terminal_dock_pct`.
    Split,
    /// The dock alone, filling the center.
    Term,
}

impl DockLayout {
    /// The next layout in the cycle: agent, split, terminal, agent.
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Agent => Self::Split,
            Self::Split => Self::Term,
            Self::Term => Self::Agent,
        }
    }

    /// The word the layout control shows for it.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Split => "split",
            Self::Term => "term",
        }
    }
}

/// One center part's grid as last snapshotted, and what everything stamped
/// against it needs to know about that grid.
pub(crate) struct PartSnapshot {
    /// Reusable buffer, to avoid allocating terminal cells every frame.
    pub(crate) buf: TerminalSnapshot,
    /// The pty that last filled `buf`, so a switch to another pty rebuilds it
    /// and retires what was stamped against the old one.
    pub(crate) last_id: Option<String>,
    /// How many times this part's grid has been rebuilt, answering "has the grid
    /// moved since I looked?" even once the history ring is full.
    pub(crate) generation: u64,
}

impl Default for PartSnapshot {
    fn default() -> Self {
        Self {
            buf: TerminalSnapshot::empty(),
            last_id: None,
            generation: 0,
        }
    }
}

/// The part snapshots.
#[derive(Default)]
pub(crate) struct PartSnapshots {
    pub(crate) main: PartSnapshot,
    pub(crate) dock: PartSnapshot,
}

impl PartSnapshots {
    pub(crate) fn get(&self, part: CenterPart) -> &PartSnapshot {
        match part {
            CenterPart::Main => &self.main,
            CenterPart::Dock => &self.dock,
        }
    }

    pub(crate) fn get_mut(&mut self, part: CenterPart) -> &mut PartSnapshot {
        match part {
            CenterPart::Main => &mut self.main,
            CenterPart::Dock => &mut self.dock,
        }
    }
}

/// Which pty each part last sent a geometry for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PartTargets {
    pub(crate) main: Option<String>,
    pub(crate) dock: Option<String>,
}

impl PartTargets {
    pub(crate) fn get(&self, part: CenterPart) -> Option<&str> {
        match part {
            CenterPart::Main => self.main.as_deref(),
            CenterPart::Dock => self.dock.as_deref(),
        }
    }

    pub(crate) fn set(&mut self, part: CenterPart, pty_id: Option<String>) {
        match part {
            CenterPart::Main => self.main = pty_id,
            CenterPart::Dock => self.dock = pty_id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FullscreenOverlay {
    None,
    Agent,
    Terminal,
    StartupLog,
}

#[derive(Clone, Debug)]
pub(crate) enum CenterMode {
    Agent,
    Diff {
        lines: Arc<Vec<Line<'static>>>,
        scroll: usize,
        /// Display-column width of the gutter (0 when line numbers are off).
        gutter_width: usize,
        /// Source paths for re-generating the diff on setting changes.
        worktree_path: String,
        rel_path: String,
    },
}

/// One diff's lines wrapped for one pane width, kept between frames: wrapping the
/// whole file every frame is too slow. The rows change with the diff, width or gutter.
#[derive(Clone, Debug)]
pub(crate) struct DiffWrapAsk {
    pub(crate) lines: Arc<Vec<Line<'static>>>,
    pub(crate) width: usize,
    pub(crate) gutter_width: usize,
}

/// The diff's display rows, wrapped once per diff, width and gutter setting.
pub(crate) struct DiffRowCache {
    pub(crate) lines: Arc<Vec<Line<'static>>>,
    pub(crate) width: usize,
    pub(crate) gutter_width: usize,
    pub(crate) rows: Vec<Line<'static>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum KillableRuntimeKind {
    Agent,
    Terminal,
}

impl KillableRuntimeKind {
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Terminal => "terminal",
        }
    }

    pub(crate) fn badge(self) -> &'static str {
        match self {
            Self::Agent => "AGENT",
            Self::Terminal => "TERM",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RuntimeTargetId {
    Agent(String),
    /// An extra tab's provider process. Killing it makes the tab dormant, unlike
    /// `Agent`, which detaches the whole session.
    Tab(String),
    Terminal(String),
}

#[derive(Clone, Debug)]
pub(crate) struct KillableRuntime {
    pub(crate) id: RuntimeTargetId,
    pub(crate) kind: KillableRuntimeKind,
    pub(crate) label: String,
    pub(crate) context: dux_core::prose::Prose,
    pub(crate) search_text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KillRunningAction {
    Hovered,
    Selected,
    Visible,
}

impl KillRunningAction {
    pub(crate) fn button_label(self) -> &'static str {
        match self {
            Self::Hovered => "Kill Hovered",
            Self::Selected => "Kill Selected",
            Self::Visible => "Kill Visible",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KillRunningFooterAction {
    Cancel,
    Hovered,
    Selected,
    Visible,
}

impl KillRunningFooterAction {
    pub(crate) fn button_label(self) -> &'static str {
        match self {
            Self::Cancel => "Cancel",
            Self::Hovered => KillRunningAction::Hovered.button_label(),
            Self::Selected => KillRunningAction::Selected.button_label(),
            Self::Visible => KillRunningAction::Visible.button_label(),
        }
    }

    pub(crate) fn action(self) -> Option<KillRunningAction> {
        match self {
            Self::Cancel => None,
            Self::Hovered => Some(KillRunningAction::Hovered),
            Self::Selected => Some(KillRunningAction::Selected),
            Self::Visible => Some(KillRunningAction::Visible),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KillRunningFocus {
    List,
    Footer(KillRunningFooterAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChangeAgentProviderMode {
    /// Retarget the focused existing tab.
    Retarget,
    /// The new-agent-tab picker: create a fresh tab with the chosen provider.
    NewTab,
    /// The standalone agent's last step: create it in `folder`, named `name`,
    /// running the chosen provider.
    NewStandaloneAgent {
        folder: StandaloneFolder,
        name: String,
        /// The name the pet name box made, while the box was ticked, so a
        /// return to the name step shows the box as it was.
        randomized_name: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct KillRunningPrompt {
    pub(crate) runtimes: Vec<KillableRuntime>,
    /// Search and hovered-row state; multi-select and `focus` stay separate.
    pub(crate) list: SearchableList,
    pub(crate) selected_ids: HashSet<RuntimeTargetId>,
    pub(crate) focus: KillRunningFocus,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeAgentProviderOption {
    pub(crate) provider: ProviderKind,
    /// True when this provider's config has `resume_args`. Providers
    /// without resume support (e.g. Copilot CLI) always start fresh.
    pub(crate) supports_resume: bool,
    /// True when `supports_resume` AND this provider has been launched on
    /// this worktree before, so the next launch will actually resume.
    pub(crate) resume_available: bool,
    pub(crate) is_current: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeAgentProviderPrompt {
    pub(crate) session_id: String,
    /// The tab being retargeted; equals `session_id` for the session-slot tab.
    /// A placeholder when `mode` is `NewTab`, since there is no tab yet.
    pub(crate) tab_id: String,
    pub(crate) session_label: String,
    pub(crate) worktree_path: String,
    pub(crate) options: Vec<ChangeAgentProviderOption>,
    pub(crate) selected: usize,
    pub(crate) mode: ChangeAgentProviderMode,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeDefaultProviderOption {
    pub(crate) provider: ProviderKind,
    pub(crate) is_current: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeDefaultProviderPrompt {
    pub(crate) current: ProviderKind,
    pub(crate) options: Vec<ChangeDefaultProviderOption>,
    pub(crate) selected: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeProjectDefaultProviderOption {
    pub(crate) provider: Option<ProviderKind>,
    pub(crate) is_current: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeProjectDefaultProviderPrompt {
    pub(crate) project_id: String,
    pub(crate) project_name: String,
    pub(crate) current: ProviderKind,
    pub(crate) global_default: ProviderKind,
    pub(crate) inherits_global_default: bool,
    pub(crate) options: Vec<ChangeProjectDefaultProviderOption>,
    pub(crate) selected: usize,
    /// The project action list this was opened from, which closing it steps back
    /// to; `None` when nothing is behind it.
    pub(crate) return_to: Option<Box<ProjectActionsPrompt>>,
}

/// Semantic tone of an Agent Info body line, so the renderer styles by the tag
/// rather than re-parsing the prose; only the drift note is a warning.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AgentInfoTone {
    Neutral,
    Warning,
}

/// Read-only Agent Info modal state: a label and the prebuilt body lines, each
/// tagged with its [`AgentInfoTone`].
#[derive(Clone, Debug)]
pub(crate) struct AgentInfoPrompt {
    pub(crate) title: &'static str,
    pub(crate) session_label: String,
    pub(crate) lines: Vec<(String, AgentInfoTone)>,
    /// Sentences after the lines, a blank line before each, names drawn as chips.
    pub(crate) paragraphs: Vec<dux_core::prose::Prose>,
}

// The branch-drift predicate is core's `agent_tabs::branch_drifted`, the web's
// `branchDrift` twin, pinned by shared vectors.
pub(crate) use dux_core::agent_tabs::branch_drifted;

/// The attention glyph's blink rhythm: two quick hides, then steady until the
/// cycle restarts. Deliberately no separator hide at the end.
pub(crate) fn attention_blink_phase(elapsed_ms: u128) -> bool {
    match elapsed_ms % 2000 {
        200..=399 | 600..=799 => false, // blinks 1 and 2: hide
        _ => true,                      // leading show, the gap between blinks, and the hold
    }
}

/// A running "this modal is refusing to close" cue. Wall-clock only, so it runs
/// at one speed whatever the frame cadence, and `prompt` keeps it on its modal.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RefusalBlink {
    pub(crate) started: Instant,
    pub(crate) prompt: std::mem::Discriminant<PromptState>,
}

/// The location field an agent row shows and its search matches, shared by the
/// filter and the highlight so a query can never match an undisplayed field.
pub(crate) fn agent_search_location(
    engine: &dux_core::engine::Engine,
    session: &AgentSession,
) -> Option<String> {
    match &session.workspace {
        dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id,
            ..
        })
        | dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
            project_id,
            ..
        }) => engine
            .projects
            .iter()
            .find(|p| p.id == *project_id)
            .map(|p| p.name.clone()),
        dux_core::model::AgentWorkspace::Folder(folder) => Some(dux_core::home_path::shorten_home(
            std::path::Path::new(&folder.folder_path),
        )),
    }
}

/// A branch the record holds, or the browser's word for one it never held.
fn recorded_branch(branch: &str) -> &str {
    if branch.is_empty() { "Unknown" } else { branch }
}

/// The body of the held-back variables modal: a paragraph per running tab,
/// named by its prose label, then how to pass a variable on. Never a value.
pub(crate) fn held_back_paragraphs(running: &[(String, &[String])]) -> Vec<dux_core::prose::Prose> {
    if running.is_empty() {
        return vec![dux_core::agent_environment::nothing_running_prose()];
    }
    running
        .iter()
        .map(|(tab, held)| dux_core::agent_environment::held_back_from_tab_prose(tab, held))
        .chain(std::iter::once(
            dux_core::agent_environment::pass_one_on_prose(),
        ))
        .collect()
}

/// The Agent Info modal's lines about where the agent works. Branch rows exist
/// only for an agent in a worktree; a standalone agent gets its kind and
/// folder instead of a "Current:" row with an empty value.
fn push_workspace_info_lines(
    lines: &mut Vec<(String, AgentInfoTone)>,
    workspace: &dux_core::model::AgentWorkspace,
    working_copy: WorkingCopy,
) {
    match workspace {
        dux_core::model::AgentWorkspace::Managed(managed) => {
            lines.push((
                format!("Current:      {}", managed.branch_name),
                AgentInfoTone::Neutral,
            ));
            // A legacy row that was never backfilled has no branch, and the
            // browser's panel says "Unknown" for it.
            lines.push((
                format!("Original:     {}", recorded_branch(&managed.initial_branch)),
                AgentInfoTone::Neutral,
            ));
            lines.push((
                format!("Forked from:  {}", recorded_branch(&managed.source_branch)),
                AgentInfoTone::Neutral,
            ));
            if branch_drifted(&managed.branch_name, &managed.initial_branch) {
                lines.push((
                    format!(
                        "Branch changed since creation (orig: {})",
                        managed.initial_branch
                    ),
                    AgentInfoTone::Warning,
                ));
            }
            lines.push((
                format!("Worktree:     {}", managed.worktree_path),
                AgentInfoTone::Neutral,
            ));
            let gone = match working_copy {
                WorkingCopy::Missing => {
                    Some(dux_core::working_copy::MISSING_WORKING_COPY_INFO_LINE)
                }
                WorkingCopy::MissingReplaced => {
                    Some(dux_core::working_copy::REPLACED_WORKING_COPY_INFO_LINE)
                }
                WorkingCopy::Present => None,
            };
            if let Some(line) = gone {
                lines.push((line.to_string(), AgentInfoTone::Warning));
            }
        }
        dux_core::model::AgentWorkspace::Folder(folder) => {
            lines.push((
                "Kind:         Standalone agent".to_string(),
                AgentInfoTone::Neutral,
            ));
            lines.push((
                format!(
                    "Folder:       {}",
                    dux_core::home_path::shorten_home(std::path::Path::new(&folder.folder_path))
                ),
                AgentInfoTone::Neutral,
            ));
            if working_copy != WorkingCopy::Present {
                lines.push((
                    dux_core::working_copy::MISSING_FOLDER_INFO_LINE.to_string(),
                    AgentInfoTone::Warning,
                ));
            }
        }
        dux_core::model::AgentWorkspace::External(external) => {
            lines.push((
                "Kind:         Your own worktree".to_string(),
                AgentInfoTone::Neutral,
            ));
            lines.push((
                format!("Current:      {}", external.branch_name),
                AgentInfoTone::Neutral,
            ));
            lines.push((
                format!("Worktree:     {}", external.worktree_path),
                AgentInfoTone::Neutral,
            ));
        }
    }
}

/// Build the body lines of the Agent Info modal from a session, each with its
/// semantic tone so the renderer never substring-matches prose.
pub(crate) fn agent_info_lines(
    session: &AgentSession,
    project_default: Option<ProviderKind>,
    prs: &[(String, &crate::model::AgentPr)],
    working_copy: WorkingCopy,
) -> Vec<(String, AgentInfoTone)> {
    let name = session.display_label();
    // Mirror the header's "current provider" note by spelling out the divergence.
    let provider_line = match project_default {
        Some(default) if default != session.provider => format!(
            "Provider:     {} (project default: {})",
            session.provider.as_str(),
            default.as_str()
        ),
        _ => format!("Provider:     {}", session.provider.as_str()),
    };
    let mut lines = vec![
        (format!("Name:         {name}"), AgentInfoTone::Neutral),
        (provider_line, AgentInfoTone::Neutral),
    ];
    push_workspace_info_lines(&mut lines, &session.workspace, working_copy);
    lines.push((
        format!(
            "Created:      {}",
            session.created_at.format("%Y-%m-%d %H:%M")
        ),
        AgentInfoTone::Neutral,
    ));
    lines.push((
        format!("Status:       {}", session.status.as_str()),
        AgentInfoTone::Neutral,
    ));
    // Several pull requests get a heading, so each starts in the same column as
    // every other label's value; an attachment says so on its line.
    let value_column = "Pull request: ".len();
    if prs.len() > 1 {
        lines.push(("Pull requests:".to_string(), AgentInfoTone::Neutral));
    }
    for (name, pr) in prs {
        let lead = if prs.len() == 1 {
            "Pull request: ".to_string()
        } else {
            " ".repeat(value_column)
        };
        let mut line = format!("{lead}{name} ({}) {}", pr.state.word(), pr.title);
        if pr.attached {
            line.push_str(" (manually attached)");
        }
        lines.push((line, AgentInfoTone::Neutral));
    }
    lines
}

/// One row of the Tailscale-mode picker.
#[derive(Clone, Debug)]
pub(crate) struct SetTailscaleModeOption {
    pub(crate) mode: dux_core::config::TailscaleMode,
    pub(crate) is_current: bool,
}

/// The `[server] tailscale` picker, the saved mode marked.
#[derive(Clone, Debug)]
pub(crate) struct SetTailscaleModePrompt {
    pub(crate) current: dux_core::config::TailscaleMode,
    pub(crate) options: Vec<SetTailscaleModeOption>,
    pub(crate) selected: usize,
    /// Whether a listener is up right now, which decides whether picking a mode
    /// moves anything or only saves it.
    pub(crate) serving: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ChangeThemePrompt {
    pub(crate) options: Vec<crate::theme::ThemeListing>,
    pub(crate) selected: usize,
    pub(crate) current: String,
}

/// The startup-log picker's focus ring. The filter and Output pane are
/// deliberately not stops: the movement and paging keys always act regardless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupCommandLogFocus {
    List,
    Close,
}

impl StartupCommandLogFocus {
    /// The declared ring, in visual order; every stop is present.
    pub(crate) const RING: [(Self, bool); 2] = [(Self::List, true), (Self::Close, true)];
}

#[derive(Clone, Debug)]
pub(crate) struct StartupCommandLogPrompt {
    pub(crate) scope_label: dux_core::prose::Prose,
    pub(crate) entries: Vec<crate::startup::StartupCommandLogEntry>,
    pub(crate) selected: usize,
    pub(crate) filter: TextInput,
    pub(crate) searching: bool,
    pub(crate) content: String,
    pub(crate) scroll_offset: u32,
    /// The body width `scroll_offset` and any live selection were computed at,
    /// zero until laid out once; every index is into text wrapped at that width.
    pub(crate) wrap_width: u16,
    /// The output's rows wrapped at `wrap_width`, empty until a frame wraps
    /// them and cleared wherever `content` is replaced: a log can be megabytes
    /// long, so a frame or a scroll key must not wrap all of it again.
    pub(crate) wrapped: Vec<String>,
    pub(crate) focus: StartupCommandLogFocus,
    /// The project action list this was opened from, which closing it steps back
    /// to; `None` when nothing is behind it.
    pub(crate) return_to: Option<Box<ProjectActionsPrompt>>,
}

#[derive(Clone, Debug)]
pub(crate) struct StartupLogViewer {
    pub(crate) scope_label: dux_core::prose::Prose,
    pub(crate) path: Option<PathBuf>,
    pub(crate) display_name: String,
    pub(crate) content: String,
    pub(crate) scroll_offset: u32,
    /// The pane width `scroll_offset` and any live selection were computed at,
    /// zero until laid out once.
    pub(crate) wrap_width: u16,
    /// The content's rows wrapped at `wrap_width`, empty until a frame wraps
    /// them: a log can be megabytes long, so a frame or a scroll key must not
    /// wrap all of it again.
    pub(crate) wrapped: Vec<String>,
    pub(crate) search: TextInput,
    pub(crate) searching: bool,
    /// The picker this viewer was promoted from, restored when it closes;
    /// `None` means closing it closes outright.
    pub(crate) return_to: Option<Box<StartupCommandLogPrompt>>,
}

/// The rows `content` wraps to at `width`: the ones kept for that text and
/// width when there are any, so a frame or a scroll key never wraps a log that
/// can be megabytes long, else a fresh wrap the reconciling frame keeps.
pub(crate) fn startup_log_rows<'a>(
    content: &str,
    kept: &'a [String],
    wrap_width: u16,
    width: u16,
) -> std::borrow::Cow<'a, [String]> {
    if wrap_width == width && !kept.is_empty() {
        std::borrow::Cow::Borrowed(kept)
    } else {
        std::borrow::Cow::Owned(crate::app::startup_log::startup_command_log_visual_lines(
            content, width,
        ))
    }
}

/// One rendered row of the worktree manager's list, deliberately separate from
/// the adopt picker's rows: the two group by different questions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ManageWorktreeVisualRow {
    Header(&'static str),
    Empty(String),
    Entry(usize),
    /// A worktree the manager lists but never removes, by index into the
    /// manager's `others`.
    Other(usize),
    /// A left-over folder, by index into the manager's `leftovers`.
    Leftover(usize),
}

impl ManageWorktreeVisualRow {
    /// Whether this is the row `selection` names.
    pub(crate) fn shows(&self, selection: ManagerSelection) -> bool {
        match (self, selection) {
            (Self::Entry(index), ManagerSelection::Worktree(chosen))
            | (Self::Other(index), ManagerSelection::Own(chosen))
            | (Self::Leftover(index), ManagerSelection::Leftover(chosen)) => *index == chosen,
            _ => false,
        }
    }
}

/// A row of the worktree manager the cursor can rest on: a removable worktree,
/// one of the person's own an agent can start in, or a left-over folder, never
/// a held or being-removed row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManagerSelection {
    /// A removable worktree, by index into the manager's `entries`.
    Worktree(usize),
    /// One of the person's own worktrees an agent can start in, by index into
    /// the manager's `others`.
    Own(usize),
    /// A left-over folder, by index into the manager's `leftovers`.
    Leftover(usize),
}

#[derive(Clone, Debug)]
pub(crate) enum ProjectWorktreeVisualRow {
    Header(&'static str),
    Empty(String),
    Entry(usize),
}

/// Why the project chooser modal is open. A flat agent list has no project
/// header, so project-scoped entries route through it; the intent decides the action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectChooserIntent {
    /// Create a new agent in the chosen project.
    NewAgent,
    /// Create a new agent from a GitHub PR in the chosen project.
    FromPr,
    /// Look up an already-typed reference against the chosen project; the
    /// reference rides on [`App::pending_pr_reference`], so this enum stays `Copy`.
    FromPrReference,
    /// Create a new agent from an existing worktree of the chosen project.
    FromWorktree,
    /// `manage-projects`: open the chosen project's action list. The only
    /// intent that lists orphaned groups too, besides removing a project.
    Manage,
    /// A project palette command run with no agent selected: the pick is the
    /// project it acts on.
    Action(ProjectAction),
    /// Open the worktree manager for the chosen project.
    ManageWorktrees,
    /// Spawn a project-owned terminal at the chosen project's repo root.
    ProjectTerminal,
}

impl ProjectChooserIntent {
    /// Modal title reflecting the pending action.
    pub(crate) fn title(self) -> &'static str {
        match self {
            ProjectChooserIntent::NewAgent => "New agent in project",
            ProjectChooserIntent::FromPr => "New agent from PR",
            ProjectChooserIntent::FromPrReference => "Which project is this PR in?",
            ProjectChooserIntent::FromWorktree => "New agent from worktree",
            ProjectChooserIntent::Manage => "Manage project",
            ProjectChooserIntent::ManageWorktrees => "Manage worktrees in project",
            ProjectChooserIntent::ProjectTerminal => "New terminal at the project root",
            ProjectChooserIntent::Action(action) => action.chooser_title(),
        }
    }

    /// Whether the list carries orphaned groups, only where a pick can act on one.
    pub(crate) fn lists_orphans(self) -> bool {
        matches!(
            self,
            ProjectChooserIntent::Manage | ProjectChooserIntent::Action(ProjectAction::Remove)
        )
    }
}

/// One row in the project chooser: a project plus derived, display-only facts.
#[derive(Clone, Debug)]
pub(crate) struct ProjectChooserEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    /// The folder as the row prints it and a search matches it, shortened the way
    /// this chooser shortens it; empty for an orphaned group.
    pub(crate) shown_folder: String,
    pub(crate) agent_count: usize,
    pub(crate) path_missing: bool,
    /// The branch new agents start from, `None` when the project has no base
    /// recorded yet. Always `None` for an orphaned group, which has no record.
    pub(crate) base_branch: Option<String>,
    /// The row is an orphaned group, not a project: `name` is its short id and it
    /// offers only Remove project….
    pub(crate) orphaned: bool,
    /// Set where the row is a folder shortcut: what is known of its folder.
    pub(crate) shortcut: Option<dux_core::standalone_shortcuts::ShortcutCheck>,
}

impl ProjectChooserEntry {
    /// Whether picking this row does anything. Every row can be picked except
    /// a folder shortcut core says cannot be, or has not checked yet.
    pub(crate) fn is_pickable(&self) -> bool {
        self.shortcut
            .is_none_or(dux_core::standalone_shortcuts::ShortcutCheck::is_pickable)
    }

    /// Core's words for why this row is greyed out, for a folder shortcut
    /// that is. A shortcut still being checked is not greyed out.
    pub(crate) fn greyed_reason(&self) -> Option<&'static str> {
        self.shortcut
            .and_then(dux_core::standalone_shortcuts::ShortcutCheck::greyed_reason)
    }

    /// Core's words for why a pick of this row does nothing right now.
    pub(crate) fn pick_refusal(&self) -> Option<&'static str> {
        self.shortcut
            .and_then(dux_core::standalone_shortcuts::ShortcutCheck::refusal)
    }
}

/// The project chooser at the top of the standalone picker: the user's projects
/// as folder shortcuts. Empty, and so not drawn, in the add-project browser.
#[derive(Clone, Debug, Default)]
pub(crate) struct StandaloneProjectChooser {
    /// One row per project, in core's order.
    pub(crate) entries: Vec<ProjectChooserEntry>,
    /// Core's sentence about what a shortcut does and does not bring along.
    pub(crate) caption: &'static str,
    pub(crate) list: SearchableList,
    /// True while the chooser, not the folder explorer below it, has focus.
    pub(crate) focused: bool,
}

impl StandaloneProjectChooser {
    /// Whether there is a chooser to draw and to give focus to.
    pub(crate) fn is_shown(&self) -> bool {
        !self.entries.is_empty()
    }

    /// The rows the query leaves, as indices into `entries`.
    pub(crate) fn visible(&self) -> Vec<usize> {
        self.list
            .visible_indices(&self.entries, pick_project_matches)
    }

    /// The row under the cursor.
    pub(crate) fn highlighted(&self) -> Option<&ProjectChooserEntry> {
        self.visible()
            .get(self.list.selected)
            .and_then(|&index| self.entries.get(index))
    }

    /// Move the cursor one visible row, greyed-out rows included. False when
    /// there is no row that way, which going down hands the keys to the explorer.
    pub(crate) fn move_cursor(&mut self, direction: ScrollDirection) -> bool {
        let before = self.list.selected;
        match direction {
            ScrollDirection::Down => self.list.move_down(self.visible().len()),
            ScrollDirection::Up => self.list.move_up(),
        }
        self.list.selected != before
    }

    /// Move the cursor `rows` visible rows, stopping at either end: what a
    /// wheel notch does.
    pub(crate) fn scroll_cursor(&mut self, direction: ScrollDirection, rows: usize) {
        for _ in 0..rows {
            if !self.move_cursor(direction) {
                break;
            }
        }
    }
}

/// One action a project's action list offers. The rows follow the browser's
/// project `⋯` menu in order and words, except where the TUI has no such screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectAction {
    NewAgent,
    NewAgentFromPr,
    Worktrees,
    NewTerminal,
    Pull,
    CheckoutDefaultBranch,
    ChangeBaseBranch,
    Info,
    DefaultProvider,
    AutoReopen,
    StartupCommand,
    Environment,
    StartupLogs,
    Delete,
    Remove,
    /// Never a row: `copy-path` run with no agent selected copies the path of
    /// the project picked from the list.
    CopyPath,
}

impl ProjectAction {
    /// Every row of a real project's action list, in order; "New agent from PR…"
    /// is dropped where GitHub is unavailable.
    pub(crate) const ROWS: [ProjectAction; 15] = [
        ProjectAction::NewAgent,
        ProjectAction::NewAgentFromPr,
        ProjectAction::Worktrees,
        ProjectAction::NewTerminal,
        ProjectAction::Pull,
        ProjectAction::CheckoutDefaultBranch,
        ProjectAction::ChangeBaseBranch,
        ProjectAction::Info,
        ProjectAction::DefaultProvider,
        ProjectAction::AutoReopen,
        ProjectAction::StartupCommand,
        ProjectAction::Environment,
        ProjectAction::StartupLogs,
        ProjectAction::Delete,
        ProjectAction::Remove,
    ];

    /// The row's words; a trailing `…` marks a row that opens a dialog or asks
    /// first. The auto-reopen row's label comes from [`App::project_action_rows`].
    pub(crate) fn label(self) -> &'static str {
        match self {
            ProjectAction::NewAgent => "New agent…",
            ProjectAction::NewAgentFromPr => "New agent from PR…",
            ProjectAction::Worktrees => "Worktrees…",
            ProjectAction::NewTerminal => "New terminal at the project root",
            ProjectAction::Pull => "Pull project",
            ProjectAction::CheckoutDefaultBranch => "Check out default branch…",
            ProjectAction::ChangeBaseBranch => "Change base branch…",
            ProjectAction::Info => "Project info…",
            ProjectAction::DefaultProvider => "Default provider…",
            ProjectAction::AutoReopen => "Auto-reopen agents",
            ProjectAction::StartupCommand => "Startup command…",
            ProjectAction::Environment => "Environment…",
            ProjectAction::StartupLogs => "Startup command logs for all agents…",
            ProjectAction::Delete => "Delete project…",
            ProjectAction::Remove => "Remove project…",
            ProjectAction::CopyPath => "Copy project path",
        }
    }

    /// The title of the project list when this action was started from the
    /// palette with no agent selected, so the list says what a pick will do.
    pub(crate) fn chooser_title(self) -> &'static str {
        match self {
            ProjectAction::NewAgent => "New agent in project",
            ProjectAction::NewAgentFromPr => "New agent from PR",
            ProjectAction::Worktrees => "Manage worktrees in project",
            ProjectAction::NewTerminal => "New terminal at the project root",
            ProjectAction::Pull => "Pull project",
            ProjectAction::CheckoutDefaultBranch => "Check out default branch",
            ProjectAction::ChangeBaseBranch => "Change base branch",
            ProjectAction::Info => "Project info",
            ProjectAction::DefaultProvider => "Change project default provider",
            ProjectAction::AutoReopen => "Toggle auto-reopen agents",
            ProjectAction::StartupCommand => "Configure startup command",
            ProjectAction::Environment => "Configure project environment",
            ProjectAction::StartupLogs => "Read startup command logs",
            ProjectAction::Delete => "Delete project",
            ProjectAction::Remove => "Remove project",
            ProjectAction::CopyPath => "Copy project path",
        }
    }

    /// Whether the action is shown unavailable while the project's folder is
    /// missing; the other rows answer for themselves when run.
    pub(crate) fn needs_folder(self) -> bool {
        match self {
            ProjectAction::NewAgent
            | ProjectAction::NewTerminal
            | ProjectAction::ChangeBaseBranch => true,
            ProjectAction::NewAgentFromPr
            | ProjectAction::Worktrees
            | ProjectAction::Pull
            | ProjectAction::CheckoutDefaultBranch
            | ProjectAction::Info
            | ProjectAction::DefaultProvider
            | ProjectAction::AutoReopen
            | ProjectAction::StartupCommand
            | ProjectAction::Environment
            | ProjectAction::StartupLogs
            | ProjectAction::Delete
            | ProjectAction::Remove
            | ProjectAction::CopyPath => false,
        }
    }
}

/// What a project's action list is about: a project or an orphaned group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectActionsTarget {
    Project { id: String },
    Orphaned { project_id: String, name: String },
}

/// One row of a project's action list, as painted: the action, its words, and
/// why it cannot run right now, when it cannot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectActionRow {
    pub(crate) action: ProjectAction,
    pub(crate) label: String,
    pub(crate) unavailable: Option<dux_core::status_text::StatusText>,
}

/// `manage-projects`' second step: one project's actions, derived from the live
/// project on every paint, so only the target and the cursor are kept.
#[derive(Clone, Debug)]
pub(crate) struct ProjectActionsPrompt {
    pub(crate) target: ProjectActionsTarget,
    /// Index into the rows as last placed. The rows can change under it, so the
    /// cursor is resolved through `action` first.
    pub(crate) selected: usize,
    /// The action the cursor is on, so a row set that changes keeps the cursor
    /// on the same action and Enter runs what is highlighted.
    pub(crate) action: Option<ProjectAction>,
    /// The project list this was opened from, as the user left it, so Escape
    /// steps back to it. `None` when nothing is behind it.
    pub(crate) return_to: Option<SearchableList>,
}

/// The read-only Project info screen: the facts the browser's dialog shows and
/// the action list to go back to.
#[derive(Clone, Debug)]
pub(crate) struct ProjectInfoPrompt {
    pub(crate) project_name: String,
    /// (label, value) pairs. A value that is a name renders as a chip.
    pub(crate) rows: Vec<ProjectInfoRow>,
    pub(crate) return_to: Option<Box<ProjectActionsPrompt>>,
}

/// One fact on the Project info screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectInfoRow {
    pub(crate) label: &'static str,
    pub(crate) value: String,
    /// The value is a name (a path, a branch, a command, a provider) and
    /// renders as the name chip; otherwise it is plain words.
    pub(crate) is_name: bool,
}

/// The Change base branch picker: every branch the project folder can switch to,
/// loaded in a worker after one bounded fetch of origin.
#[derive(Clone, Debug)]
pub(crate) struct ChangeBaseBranchPrompt {
    pub(crate) project_id: String,
    pub(crate) project_name: String,
    /// The base recorded when the picker opened; `None` when there is none yet.
    pub(crate) current_base: Option<String>,
    /// The listing worker has not answered yet.
    pub(crate) loading: bool,
    pub(crate) branches: Vec<dux_core::git::BranchChoice>,
    /// Who holds each held branch, resolved by the listing worker so no paint
    /// touches the filesystem.
    pub(crate) holders: HashMap<String, BranchHolder>,
    /// Why origin's branches are shown as last fetched, when they are.
    pub(crate) fetch_note: Option<String>,
    /// Why there is no listing at all, when the listing itself failed.
    pub(crate) error: Option<String>,
    /// `/`-search over branch names; `selected` indexes the visible rows.
    pub(crate) list: SearchableList,
    pub(crate) return_to: Option<Box<ProjectActionsPrompt>>,
}

/// "Change base branch?" over the picker it was raised from.
#[derive(Clone, Debug)]
pub(crate) struct ConfirmChangeBaseBranchPrompt {
    pub(crate) previous: ChangeBaseBranchPrompt,
    pub(crate) branch: String,
    pub(crate) focus: ConfirmFocus,
}

/// The branch listing worker's answer, tagged with the project it is about so
/// an answer for a picker the user already closed is dropped.
pub(crate) struct BranchListingAnswer {
    pub(crate) project_id: String,
    pub(crate) result: Result<dux_core::base_branch::BranchListing, String>,
    /// Who holds each held branch, by branch name.
    pub(crate) holders: HashMap<String, BranchHolder>,
}

/// The worktree holding a branch: its folder, and the agent working there when
/// dux knows one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchHolder {
    pub(crate) agent: Option<String>,
    pub(crate) path: String,
}

/// How the branch listing's keyed busy ends, decided when the answer lands.
#[derive(Clone, Debug)]
pub(crate) enum BranchListingOutcome {
    /// The picker shows the branches; the list on screen is the confirmation.
    Loaded,
    Failed(String),
    /// The picker was closed before the answer arrived.
    Dismissed,
}

/// The in-flight branch listing: the one-shot channel its worker answers on and
/// the keyed status op whose busy spins until then.
pub(crate) struct PendingBranchListing {
    pub(crate) rx: mpsc::Receiver<BranchListingAnswer>,
    pub(crate) op: dux_core::engine::HandlerStatusOp<BranchListingOutcome>,
}

/// Leave a search row and clear the query in one press, the Escape semantics every
/// filterable modal shares. True when there was something to leave.
pub(crate) fn exit_search_clearing_filter(searching: &mut bool, filter: &mut TextInput) -> bool {
    let had_something = *searching || !filter.is_empty();
    *searching = false;
    filter.clear();
    had_something
}

/// Shared search and selection state for filterable list modals. `selected`
/// always indexes the visible, filtered list, never the full item list.
#[derive(Clone, Debug, Default)]
pub(crate) struct SearchableList {
    pub(crate) filter: TextInput,
    pub(crate) searching: bool,
    pub(crate) selected: usize,
}

impl SearchableList {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// True when a search row should be shown: search mode is active, or a query
    /// has been committed (so the filtered result stays visible).
    pub(crate) fn is_filtering(&self) -> bool {
        self.searching || !self.filter.is_empty()
    }

    /// Indices of `items` matching the current query; `needle` is trimmed and
    /// lowercased, and an empty query matches everything in order.
    pub(crate) fn visible_indices<T>(
        &self,
        items: &[T],
        matches: impl Fn(&T, &str) -> bool,
    ) -> Vec<usize> {
        let needle = self.filter.text.trim().to_lowercase();
        items
            .iter()
            .enumerate()
            .filter(|(_, it)| needle.is_empty() || matches(it, &needle))
            .map(|(i, _)| i)
            .collect()
    }

    /// Enter search mode, cursor at the end of any existing query.
    pub(crate) fn begin_search(&mut self) {
        self.filter.move_end();
        self.searching = true;
    }

    /// Leave search mode, drop the query and reset the selection to the top of
    /// the restored list.
    pub(crate) fn exit_search_clearing_filter(&mut self) -> bool {
        let left = exit_search_clearing_filter(&mut self.searching, &mut self.filter);
        if left {
            self.selected = 0;
        }
        left
    }

    pub(crate) fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub(crate) fn move_down(&mut self, visible_len: usize) {
        if self.selected + 1 < visible_len {
            self.selected += 1;
        }
    }

    /// Apply `edit` to the query. A text change moves the highlight to the first
    /// match, so Enter after typing picks the top row; a caret move leaves it.
    pub(crate) fn edit_filter(&mut self, edit: impl FnOnce(&mut TextInput) -> bool) -> bool {
        let before = self.filter.text.clone();
        let handled = edit(&mut self.filter);
        if self.filter.text != before {
            self.selected = 0;
        }
        handled
    }

    /// Keep `selected` within `[0, visible_len)`, for a list whose rows
    /// changed under an unchanged query.
    pub(crate) fn clamp_selected(&mut self, visible_len: usize) {
        if self.selected >= visible_len {
            self.selected = visible_len.saturating_sub(1);
        }
    }
}

/// The project chooser's match predicate: case-insensitive substring over the
/// name or printed folder. `needle` is expected pre-lowercased.
pub(crate) fn pick_project_matches(entry: &ProjectChooserEntry, needle: &str) -> bool {
    dux_core::standalone_shortcuts::project_matches_query(&entry.name, &entry.shown_folder, needle)
}

/// The kill-running dialog's match predicate: case-insensitive substring over a
/// runtime's precomputed search text. `needle` is expected pre-lowercased.
pub(crate) fn kill_running_matches(runtime: &KillableRuntime, needle: &str) -> bool {
    runtime.search_text.to_lowercase().contains(needle)
}

#[derive(Clone, Debug)]
pub(crate) struct PickProjectWorktreePrompt {
    pub(crate) project: Project,
    pub(crate) entries: Vec<ProjectWorktreeEntry>,
    pub(crate) loading: bool,
    pub(crate) selected: Option<usize>,
    pub(crate) error: Option<String>,
}

/// The worktree manager's list state.
#[derive(Clone, Debug)]
pub(crate) struct ManageWorktreesPrompt {
    pub(crate) project: Project,
    pub(crate) entries: Vec<dux_core::worktree_manager::ManagedWorktree>,
    /// The worktrees it lists but never removes: the person's own, and those
    /// dux cannot tell who made that it does not remove.
    pub(crate) others: Vec<ProjectWorktreeEntry>,
    /// The folders a delete left behind, listed after the worktrees.
    pub(crate) leftovers: Vec<dux_core::leftover_folders::LeftoverFolder>,
    pub(crate) loading: bool,
    /// The row under the cursor, one of [`manager_selectable_rows`].
    pub(crate) selected: Option<ManagerSelection>,
    pub(crate) error: Option<String>,
    /// The project action list this was opened from, which closing it steps back
    /// to; `None` when nothing is behind it.
    pub(crate) return_to: Option<Box<ProjectActionsPrompt>>,
}

/// The manager's removal confirmation, carrying the list it came from so Cancel
/// and Esc put it back.
#[derive(Clone, Debug)]
pub(crate) struct ConfirmDeleteWorktreePrompt {
    pub(crate) previous: ManageWorktreesPrompt,
    pub(crate) project: Project,
    pub(crate) path: PathBuf,
    /// The row label: the branch, or a "detached <sha>" stand-in for display only.
    pub(crate) label: String,
    /// The branch the worktree is on, `None` when detached; it decides whether
    /// the branch checkbox exists at all.
    pub(crate) branch: Option<String>,
    /// Who made the worktree; one dux cannot tell it made gets its own
    /// confirmation, with no branch checkbox.
    pub(crate) maker: dux_core::worktree_manager::ManagerMaker,
    /// Whether the worktree holds uncommitted work, or why dux could not check
    /// it; the confirmation says which.
    pub(crate) dirty: dux_core::worktree_manager::DirtyState,
    pub(crate) delete_branch: bool,
    pub(crate) focus: DeleteWorktreeFocus,
}

impl ConfirmDeleteWorktreePrompt {
    /// Whether the branch checkbox is rendered, and so whether the focus ring has
    /// its checkbox stop: only for a branch on a worktree dux knows it made whose folder is
    /// there.
    pub(crate) fn has_branch_checkbox(&self) -> bool {
        self.branch.is_some()
            && self.maker == dux_core::worktree_manager::ManagerMaker::Dux
            && self.dirty != dux_core::worktree_manager::DirtyState::NoFolder
    }

    /// What the person was asked, and answered, by this confirmation.
    pub(crate) fn asked(&self) -> dux_core::worktree_manager::RemovalAsked {
        use dux_core::worktree_manager::{BranchRemoval, ManagerMaker, RemovalAsked};
        match self.maker {
            ManagerMaker::Unknown(_) => RemovalAsked::MakerUnknown,
            ManagerMaker::Dux if self.delete_branch && self.has_branch_checkbox() => {
                RemovalAsked::Duxs(BranchRemoval::Delete)
            }
            ManagerMaker::Dux => RemovalAsked::Duxs(BranchRemoval::Keep),
        }
    }
}

/// What a left-over folder's action list offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeftoverFolderAction {
    CopyPath,
    DeleteFolder,
}

impl LeftoverFolderAction {
    /// The row's label; a trailing `…` marks the one that opens a confirmation.
    pub(crate) fn label(self, folder: &dux_core::leftover_folders::LeftoverFolder) -> &'static str {
        match self {
            Self::CopyPath => "Copy path",
            Self::DeleteFolder if folder.folder_present => "Delete folder…",
            Self::DeleteFolder if folder.branches.len() == 1 => "Delete branch…",
            Self::DeleteFolder => "Delete branches…",
        }
    }
}

/// One left-over folder's actions, carrying the manager it came from so closing
/// it puts the listing back.
#[derive(Clone, Debug)]
pub(crate) struct LeftoverFolderActionsPrompt {
    pub(crate) previous: ManageWorktreesPrompt,
    pub(crate) folder: dux_core::leftover_folders::LeftoverFolder,
    /// The rows, in order, decided when the list opens.
    pub(crate) actions: Vec<LeftoverFolderAction>,
    /// Index into `actions`.
    pub(crate) selected: usize,
}

impl LeftoverFolderActionsPrompt {
    /// The list for `folder`. Delete is absent while something uses the folder,
    /// and when there is nothing a delete could remove.
    pub(crate) fn new(
        previous: ManageWorktreesPrompt,
        folder: dux_core::leftover_folders::LeftoverFolder,
    ) -> Self {
        let mut actions = vec![LeftoverFolderAction::CopyPath];
        if folder.busy.is_none() && folder.offers_delete() {
            actions.push(LeftoverFolderAction::DeleteFolder);
        }
        Self {
            previous,
            folder,
            actions,
            selected: 0,
        }
    }
}

/// What the action list of one of the person's own worktrees offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnWorktreeAction {
    StartAgent,
    CopyPath,
}

impl OwnWorktreeAction {
    /// The row's label; a trailing `…` marks the one that opens a prompt.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::StartAgent => "New agent in this worktree…",
            Self::CopyPath => "Copy path",
        }
    }
}

/// The actions of one of the person's own worktrees an agent can start in,
/// carrying the manager it came from so closing it puts the listing back.
#[derive(Clone, Debug)]
pub(crate) struct OwnWorktreeActionsPrompt {
    pub(crate) previous: ManageWorktreesPrompt,
    pub(crate) worktree: ProjectWorktreeEntry,
    /// The rows, in order.
    pub(crate) actions: Vec<OwnWorktreeAction>,
    /// Index into `actions`.
    pub(crate) selected: usize,
}

impl OwnWorktreeActionsPrompt {
    /// The list for `worktree`: starting an agent in it and copying its path,
    /// and nothing that removes it.
    pub(crate) fn new(previous: ManageWorktreesPrompt, worktree: ProjectWorktreeEntry) -> Self {
        Self {
            previous,
            worktree,
            actions: vec![OwnWorktreeAction::StartAgent, OwnWorktreeAction::CopyPath],
            selected: 0,
        }
    }
}

/// The confirmation of a left-over folder's delete, carrying the action list it
/// came from so Cancel and Escape put it back.
#[derive(Clone, Debug)]
pub(crate) struct ConfirmDeleteLeftoverFolderPrompt {
    pub(crate) previous: LeftoverFolderActionsPrompt,
    /// Whether the kept branches a delete can remove are deleted too; always true
    /// for a folder already gone.
    pub(crate) delete_branches: bool,
    pub(crate) focus: DeleteWorktreeFocus,
}

impl ConfirmDeleteLeftoverFolderPrompt {
    pub(crate) fn folder(&self) -> &dux_core::leftover_folders::LeftoverFolder {
        &self.previous.folder
    }

    /// Whether the branch checkbox is rendered; a folder already gone has none,
    /// since deleting its kept branches is the whole action.
    pub(crate) fn has_branch_checkbox(&self) -> bool {
        self.folder().folder_present && !self.folder().branches.is_empty()
    }
}

/// Which control has focus in the recreate-working-copy confirmation; the
/// checkbox stop exists only while the dialog offers to restart tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RecreateWorkingCopyFocus {
    #[default]
    Cancel,
    Recreate,
    RestartCheckbox,
}

/// Which control has focus in the worktree-removal confirmation; it mirrors
/// [`DeleteAgentFocus`], including the conditional checkbox stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeleteWorktreeFocus {
    Cancel,
    Delete,
    Checkbox,
}

/// The question a worktree kept for the programs in it puts.
#[derive(Clone, Debug)]
pub(crate) struct StopProgramsPrompt {
    /// What the engine asked, sent back with the answer.
    pub(crate) ask: dux_core::folder_programs::StopProgramsAsk,
    /// Keep (the safe default) or Stop and delete.
    pub(crate) focus: ConfirmFocus,
    /// The key of the stop's busy while the programs stop; its final closes
    /// the dialog.
    pub(crate) stopping: Option<String>,
    /// Who the guard named when it refused the stop; the confirm then goes
    /// ahead over exactly these.
    pub(crate) attached: Vec<dux_core::attachments::Blocker>,
}

#[derive(Clone, Debug)]
pub(crate) struct ConfirmKillRunningPrompt {
    pub(crate) previous: KillRunningPrompt,
    pub(crate) action: KillRunningAction,
    pub(crate) target_ids: Vec<RuntimeTargetId>,
    pub(crate) focus: ConfirmFocus,
    /// Who confirming would cut off, named once the guard refuses it.
    pub(crate) attached: Vec<dux_core::attachments::Blocker>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigReloadFailedFocus {
    Close,
    Apply,
    Checkbox,
}

/// What deleting this agent is about, and so whether the modal has a removal to
/// offer: a standalone agent has no worktree, only a created folder a box, and
/// a worktree the person made offers nothing to remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeleteAgentTarget {
    /// A managed working copy dux owns.
    Managed {
        /// The branch the worktree is on, named before git has answered.
        branch_name: String,
        /// True when other sessions share this worktree, which is always
        /// preserved, so the checkbox is hidden and a note is shown instead.
        worktree_shared: bool,
    },
    /// A standalone agent's folder. `created` is the folder box for a folder dux
    /// created, `None` for one the user chose, which deleting leaves as it is.
    Folder {
        folder_label: String,
        created: Option<CreatedFolderBox>,
    },
    /// A worktree the person made, which deleting leaves as it is with its
    /// branch, so the modal has no box.
    External {
        /// The worktree, home-shortened.
        worktree_label: String,
        /// The branch it is on, empty when none is checked out.
        branch_name: String,
    },
}

/// What the delete dialog's worker found about a folder dux created: the agent
/// asked for, the folder's file count, and another agent using the folder.
pub(crate) type FolderFilesAnswer = (String, dux_core::agent_folders::FolderFiles, Option<String>);

/// The delete dialog's "also delete its folder" box, for a folder dux created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CreatedFolderBox {
    /// Whether the box is ticked. Ticked when the dialog opens.
    pub(crate) delete: bool,
    /// How many files the folder holds, counted off the UI thread; `None`
    /// until the count lands.
    pub(crate) files: Option<dux_core::agent_folders::FolderFiles>,
    /// Another agent using the folder, by its label, found with the count.
    /// The folder then stays, so the box is not offered.
    pub(crate) shared_with: Option<String>,
}

impl DeleteAgentTarget {
    /// Whether this dialog offers the "also remove the worktree" checkbox, the
    /// single answer the renderer, focus ring and click handler read.
    pub(crate) fn offers_worktree_checkbox(&self) -> bool {
        match self {
            Self::Managed {
                worktree_shared, ..
            } => !worktree_shared,
            Self::Folder { .. } | Self::External { .. } => false,
        }
    }

    /// Whether this dialog offers the "also delete the branch" checkbox: git will
    /// not delete a branch still checked out, so nothing is on offer if it stays.
    pub(crate) fn offers_branch_checkbox(
        &self,
        worktree: dux_core::engine::WorktreeOnDelete,
    ) -> bool {
        worktree == dux_core::engine::WorktreeOnDelete::Remove && self.offers_worktree_checkbox()
    }

    /// Whether this dialog offers the "also delete its folder" checkbox: only for
    /// a folder dux created that no other agent uses.
    pub(crate) fn offers_folder_checkbox(&self) -> bool {
        self.folder_box().is_some()
    }

    /// The folder box, for a folder dux created that no other agent uses.
    pub(crate) fn folder_box(&self) -> Option<&CreatedFolderBox> {
        match self {
            Self::Managed { .. } | Self::Folder { created: None, .. } | Self::External { .. } => {
                None
            }
            Self::Folder {
                created: Some(folder_box),
                ..
            } => folder_box.shared_with.is_none().then_some(folder_box),
        }
    }

    /// The folder answer the delete sends: the box's for a folder dux created, keep where the
    /// dialog says another agent uses it, `None` for a folder the user chose, which dux never
    /// removes.
    pub(crate) fn folder_answer(&self) -> Option<bool> {
        match self {
            Self::Managed { .. } | Self::Folder { created: None, .. } | Self::External { .. } => {
                None
            }
            Self::Folder {
                created: Some(folder_box),
                ..
            } => Some(folder_box.shared_with.is_none() && folder_box.delete),
        }
    }

    /// The branch boxes' answers. `None` means nobody was asked, not unticked;
    /// until git answers, the boxes pin nothing.
    pub(crate) fn branch_answers(
        &self,
        worktree: dux_core::engine::WorktreeOnDelete,
        offer: &DeleteBranchOffer,
        delete_branch: Option<bool>,
        delete_other_branches: Option<bool>,
    ) -> Option<dux_core::branch_history::BranchAnswersWire> {
        use dux_core::branch_history::{BoxWire, BranchAnswersWire, PinnedBranch, Unchecked};
        if !self.offers_branch_checkbox(worktree) {
            return None;
        }
        let unchecked = |why| BoxWire {
            unchecked: Some(why),
            ..BoxWire::default()
        };
        let offer = match offer {
            DeleteBranchOffer::Pending | DeleteBranchOffer::Failed(_) => {
                let why = if matches!(offer, DeleteBranchOffer::Pending) {
                    Unchecked::Pending
                } else {
                    Unchecked::Failed
                };
                return Some(BranchAnswersWire {
                    current: Some(unchecked(why)),
                    others: Some(unchecked(why)),
                });
            }
            DeleteBranchOffer::Ready(offer) => offer,
        };
        let pinned =
            |ticked: bool, branches: &[&dux_core::branch_history::OfferedBranch]| BoxWire {
                delete: ticked,
                branches: if ticked {
                    branches
                        .iter()
                        .map(|branch| PinnedBranch {
                            name: branch.name.clone(),
                            oid: branch.oid.clone(),
                        })
                        .collect()
                } else {
                    Vec::new()
                },
                unchecked: None,
                offered: branches.iter().map(|branch| branch.name.clone()).collect(),
            };
        // A box whose loss git could not count cannot be answered, so it is
        // a failed check and keeps its branches whatever the default says.
        let [current_uncounted, others_uncounted] = offer.count_failures();
        let current = match &offer.current {
            Some(_) if current_uncounted.is_some() => unchecked(Unchecked::Failed),
            Some(current) => pinned(
                delete_branch.unwrap_or_else(|| offer.current_default()),
                &[current],
            ),
            // The project's own branch is offered in no box; any other branch git
            // could not read is a failed check, decided from the name it was read for.
            None if offer.protected.contains(&offer.current_name) => {
                unchecked(Unchecked::NotOffered)
            }
            None => unchecked(Unchecked::Failed),
        };
        let others = if offer.others.is_empty() {
            unchecked(Unchecked::NotOffered)
        } else if others_uncounted.is_some() {
            unchecked(Unchecked::Failed)
        } else {
            let others: Vec<&dux_core::branch_history::OfferedBranch> =
                offer.others.iter().collect();
            pinned(
                delete_other_branches.unwrap_or_else(|| offer.others_default()),
                &others,
            )
        };
        Some(BranchAnswersWire {
            current: Some(current),
            others: Some(others),
        })
    }
}

/// What the delete dialog knows about the agent's branches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeleteBranchOffer {
    /// The worker has not answered yet.
    Pending,
    /// The branches, each pinned to the commit a tick would delete, and the
    /// worktree's uncommitted files; boxed because it is far larger than the rest.
    Ready(Box<dux_core::branch_history::BranchOffer>),
    /// Why git could not be asked.
    Failed(String),
}

impl DeleteBranchOffer {
    /// The state once git's answer has landed.
    pub(crate) fn answered(offer: dux_core::branch_history::BranchOffer) -> Self {
        Self::Ready(Box::new(offer))
    }

    /// git's answer, when it has landed.
    pub(crate) fn ready(&self) -> Option<&dux_core::branch_history::BranchOffer> {
        match self {
            Self::Ready(offer) => Some(offer.as_ref()),
            Self::Pending | Self::Failed(_) => None,
        }
    }

    /// Whether the first box can be answered: it is offered and git counted what
    /// it would lose; one git could not count keeps its branch.
    pub(crate) fn current_answerable(&self) -> bool {
        self.ready()
            .is_some_and(|offer| offer.current.is_some() && offer.count_failures()[0].is_none())
    }

    /// Whether the second box can be answered, as for the first.
    pub(crate) fn others_answerable(&self) -> bool {
        self.ready()
            .is_some_and(|offer| !offer.others.is_empty() && offer.count_failures()[1].is_none())
    }

    /// Whether the first box shows ticked: the answer, else its default, and
    /// never while it cannot be answered.
    pub(crate) fn current_ticked(&self, answer: Option<bool>) -> bool {
        self.current_answerable()
            && answer.unwrap_or_else(|| {
                self.ready()
                    .is_some_and(dux_core::branch_history::BranchOffer::current_default)
            })
    }

    /// Whether the second box shows ticked: the answer, else its default, and
    /// never while it cannot be answered.
    pub(crate) fn others_ticked(&self, answer: Option<bool>) -> bool {
        self.others_answerable()
            && answer.unwrap_or_else(|| {
                self.ready()
                    .is_some_and(dux_core::branch_history::BranchOffer::others_default)
            })
    }
}

pub(crate) use dux_core::branch_history::ProjectDeleteQuestion;

/// What git said a delete of a project does: which of its agents' worktrees
/// go and stay, and the commits the branches that go with them hold alone.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectDeleteLook {
    pub(crate) project_id: String,
    /// What git was asked about.
    pub(crate) asked_for: ProjectDeleteQuestion,
    pub(crate) worktrees: dux_core::project_prose::ProjectWorktrees,
    pub(crate) lost_commits: Vec<dux_core::branch_history::AgentLostCommits>,
}

/// One agent worktree the Delete Project dialog warns about, with the count of
/// files not committed, `None` while git is still being asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectWorktreeFiles {
    pub(crate) session_id: String,
    pub(crate) agent_label: String,
    pub(crate) answer: Option<dux_core::delete_agent_prose::UncommittedAnswer>,
}

/// One worktree's uncommitted-file count, tagged with its project and agent so a
/// count from a dialog since closed cannot land in another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectWorktreeFilesAnswer {
    pub(crate) project_id: String,
    pub(crate) session_id: String,
    pub(crate) answer: dux_core::delete_agent_prose::UncommittedAnswer,
}

/// The worker counting the Delete Project dialog's worktrees in queue order.
/// Dropping it stops the count: `cancelled` is set and the queue closes.
#[derive(Debug)]
pub(crate) struct ProjectWorktreeFilesJob {
    /// The project whose dialog asked.
    pub(crate) project_id: String,
    /// Worktrees still to count: the agent's session id and where to count, with what git must
    /// find there first.
    pub(crate) queue: mpsc::Sender<(String, dux_core::engine::PushedProbe)>,
    pub(crate) answers: mpsc::Receiver<ProjectWorktreeFilesAnswer>,
    pub(crate) cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for ProjectWorktreeFilesJob {
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

/// A landed branch offer, tagged with the agent it was read for so a stale one
/// cannot be rendered against a different agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchOfferAnswer {
    pub(crate) session_id: String,
    /// What git answered.
    pub(crate) offer: dux_core::branch_history::BranchOffer,
}

/// Which selectable element has focus in the Delete Agent confirmation; which
/// stops exist is answered by the target's checkbox questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeleteAgentFocus {
    Cancel,
    Delete,
    WorktreeCheckbox,
    /// The "also delete the branch" box, which exists only while the worktree
    /// box is ticked.
    BranchCheckbox,
    /// The "also delete the other branches" box, which exists only while the
    /// worktree box is ticked and the agent was on another branch.
    OtherBranchesCheckbox,
    /// The "also delete its folder" box, which exists only for a standalone
    /// agent whose folder dux created.
    FolderCheckbox,
}

/// The folder browser's path-completion lookup: an answer for anything but the
/// newest ask, or for a path since edited, is dropped.
#[derive(Debug, Default)]
pub(crate) struct PathCompletion {
    /// The id the next ask gets.
    pub(crate) next: u64,
    /// The newest ask still out.
    pub(crate) ask: Option<PathCompletionAsk>,
}

/// The themes the theme picker offers, read off the UI thread when it opens.
pub(crate) struct ThemePreviews {
    /// Each listed theme by id, or why it would not load.
    pub(crate) loaded: HashMap<String, Result<crate::theme::Theme, String>>,
    /// The theme in force when the picker opened, which Esc restores.
    pub(crate) original: crate::theme::Theme,
}

/// The folder browser that is open and the add-project check it has out, so an
/// answer reaches only the browser that asked for it.
#[derive(Debug, Default)]
pub(crate) struct BrowserAdd {
    /// Which browser is open: a new one is counted each time one opens.
    pub(crate) instance: u64,
    /// The check that browser has out, if any.
    pub(crate) checking: Option<u64>,
    /// The id the next check gets.
    pub(crate) next: u64,
}

/// One path-completion lookup the folder browser is waiting on.
#[derive(Debug)]
pub(crate) struct PathCompletionAsk {
    /// Which ask this is.
    pub(crate) id: u64,
    /// The path as typed when it was asked.
    pub(crate) input: String,
    /// What the answer does when it lands.
    pub(crate) on_answer: CompletionAnswer,
}

/// What a path-completion answer does when it lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompletionAnswer {
    /// Show the candidates.
    List,
    /// Show them and apply the first: a Tab arrived before they did.
    ApplyFirst,
}

/// The project the non-default-branch dialog will add once answered. Its base
/// is not stored here: confirming decides it from the checkbox's final state.
#[derive(Clone, Debug)]
pub(crate) struct PendingProjectAdd {
    pub(crate) path: String,
    pub(crate) name: String,
}

/// Which selectable element has focus in the Non-Default Branch confirmation;
/// `Checkbox` is reachable only when `BranchWarningKind::Known`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfirmNonDefaultBranchFocus {
    Cancel,
    Add,
    Checkbox,
}

/// Which selectable element has focus in the Rename Agent modal, whose name
/// field is paired with a checkbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenameSessionFocus {
    Input,
    RenameBranchCheckbox,
}

/// A standalone create in flight, under the key of its busy status.
#[derive(Clone, Debug)]
pub(crate) struct StandaloneCreate {
    pub(crate) op_id: String,
    pub(crate) folder: StandaloneFolder,
    pub(crate) name: String,
    /// The name the pet name box made, while the box was ticked.
    pub(crate) randomized_name: Option<String>,
}

/// A refused standalone create waiting to reopen its name step, with the
/// refusal its final put on the status line once that final was applied.
#[derive(Clone, Debug)]
pub(crate) struct HeldStandaloneRefusal {
    pub(crate) draft: StandaloneCreate,
    pub(crate) reason: Option<dux_core::statusline::KeyedWireStatus>,
}

/// Where a standalone agent named in [`PromptState::NameStandaloneAgent`]
/// runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StandaloneFolder {
    /// A new folder dux creates for it in the standalone agents folder, named
    /// after the agent.
    New,
    /// The absolute path of a folder the user picked in the browser.
    Picked(String),
}

/// Which control has focus in the standalone name modal. The pet name box
/// and the button exist only for [`StandaloneFolder::New`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameStandaloneAgentFocus {
    Input,
    RandomizedNameCheckbox,
    UseExistingFolder,
}

/// Which control has focus in the Create-Agent-From-PR modal; the project-first
/// action is offered only when no project has been chosen yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PullRequestInputFocus {
    Input,
    /// Only reachable when no project has been chosen yet.
    ChooseProject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameNewAgentFocus {
    Input,
    RandomizedNameCheckbox,
    /// Only reachable for `CreateAgentRequest::NewProject`: forks always
    /// copy and the other flows never do, so only fresh agents show the box.
    CopyChangesCheckbox,
    /// Only reachable while the prompt carries a [`ReviewCopyQuestion`].
    ReviewCopyCheckbox,
}

/// The question a refused pull-request create puts to the user: the server must
/// make a separate review copy, and creates stay blocked until it is agreed to.
#[derive(Clone, Debug)]
pub(crate) struct ReviewCopyQuestion {
    /// Identifies the warning shown, so a copy made necessary for a different
    /// reason since is asked about again.
    pub(crate) warned: String,
    pub(crate) warning: dux_core::prose::Prose,
    pub(crate) agreed: bool,
}

/// Which control has focus in the Clone modal, in Tab order: the single-line
/// fields, then the random-name checkbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloneProjectFocus {
    Address,
    Destination,
    AgentName,
    RandomizedNameCheckbox,
    /// Pull-request mode only, and only while the form shows the question.
    ReviewCopyCheckbox,
    /// Pull-request mode only, and only when projects exist.
    ChooseExisting,
}

/// The clone form's fields as submitted, restored on the next open when the
/// worker refuses that clone or it fails.
#[derive(Clone, Debug)]
pub(crate) struct CloneDraft {
    /// The clone's status operation, which its worker's answer names.
    pub(crate) op_id: String,
    /// The clone was refused or failed, so the next open restores the draft.
    pub(crate) restorable: bool,
    pub(crate) address: String,
    pub(crate) destination: String,
    pub(crate) destination_edited: bool,
    pub(crate) start_folder: PathBuf,
    pub(crate) agent_name: String,
    pub(crate) randomize_name: bool,
    pub(crate) randomized_name: Option<String>,
    /// The pull request a pull-request form was for. A plain clone's draft
    /// has none, and the two kinds are never restored into each other.
    pub(crate) pull_request: Option<dux_core::pr_reference::PullRequestCloneFacts>,
}

/// What the folder browser is picking a directory for: one prompt, because the
/// browsing itself is identical and a second copy would drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrowsePurpose {
    /// Add the folder as a project, through the add-project validator.
    AddProject,
    /// Run a standalone agent in the folder. Accepts anything: a plain folder is
    /// the ordinary case, and nothing is initialized in the user's directory.
    StandaloneAgent,
}

/// Which half of the Pull requests modal is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PullRequestsView {
    /// The agent's pull requests, in its order.
    PullRequests,
    /// Every branch the agent's worktree has been on, with its pull requests.
    Branches,
}

/// The Pull requests modal's own state; its rows are read from engine memory on
/// every frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PullRequestsPrompt {
    pub(crate) session_id: String,
    pub(crate) view: PullRequestsView,
    /// The selected row among the ones the view can select.
    pub(crate) cursor: usize,
    /// Whether the hidden pull requests are listed.
    pub(crate) show_hidden: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum PromptState {
    None,
    Command {
        input: TextInput,
        selected: usize,
    },
    BrowseProjects {
        /// What this browse is for; the folder listing is the same either way.
        purpose: BrowsePurpose,
        current_dir: PathBuf,
        entries: Vec<BrowserEntry>,
        loading: bool,
        selected: usize,
        filter: TextInput,
        searching: bool,
        editing_path: bool,
        path_input: TextInput,
        tab_completions: Vec<String>,
        tab_index: usize,
        /// The user's projects as folder shortcuts, above the explorer. Only
        /// the standalone picker fills it; see [`StandaloneProjectChooser`].
        project_chooser: StandaloneProjectChooser,
    },
    AddProjectFailed {
        message: dux_core::status_text::StatusText,
        return_prompt: Box<PromptState>,
        /// First visible row of the message: a long failure is how the user
        /// learns why the project was rejected, so it scrolls, clamped at render.
        scroll: u16,
    },
    /// Shown when adopting a plain folder: confirming runs `git init`, seeds a
    /// starter `.gitignore`, makes an empty initial commit, then registers it.
    ConfirmInitRepo {
        /// Absolute, canonical path of the folder being adopted.
        path: String,
        /// Display name entered by the user (empty derives it from the path).
        name: String,
        /// Starter-.gitignore candidate directory names found in the folder
        /// (display only; the worker re-derives the real list when seeding).
        candidates: Vec<String>,
        focus: ConfirmFocus, // Cancel (default) or Initialize & Add
        /// The prompt to restore on cancel, with the location and typed path intact.
        return_prompt: Box<PromptState>,
    },
    ChangeAgentProvider(ChangeAgentProviderPrompt),
    AgentInfo(AgentInfoPrompt),
    /// A first-load screen (welcome or what's-new); dismissal stamps the running
    /// version as seen when the plan says to.
    FirstLoad(FirstLoadPrompt),
    ChangeDefaultProvider(ChangeDefaultProviderPrompt),
    ChangeProjectDefaultProvider(ChangeProjectDefaultProviderPrompt),
    SetTailscaleMode(SetTailscaleModePrompt),
    ChangeTheme(ChangeThemePrompt),
    ConfigureStartupCommand {
        project_id: String,
        project_name: String,
        input: TextInput,
        focus: ConfigureFieldFocus,
        /// The project action list this was opened from; closing or saving
        /// steps back to it.
        return_to: Option<Box<ProjectActionsPrompt>>,
    },
    ConfigureProjectEnv {
        project_id: String,
        project_name: String,
        /// The variables as the editor opened on them; a save changes only
        /// those its text adds, changes or removes against these.
        opened: std::collections::BTreeMap<String, String>,
        input: TextInput,
        focus: ConfigureFieldFocus,
        /// The project action list this was opened from; closing or saving
        /// steps back to it.
        return_to: Option<Box<ProjectActionsPrompt>>,
    },
    ConfigureGlobalEnv {
        project_name: String,
        input: TextInput,
        focus: ConfigureFieldFocus,
    },
    /// The windowed startup-log browser, opened on the newest run with its output
    /// loaded; confirm promotes it to the fullscreen viewer.
    StartupCommandLogs(StartupCommandLogPrompt),
    /// The project chooser, listing every project so a project-scoped action can
    /// target one; `list.selected` indexes the visible, filtered list.
    PickProject {
        intent: ProjectChooserIntent,
        entries: Vec<ProjectChooserEntry>,
        /// Search + selection state; `selected` indexes the visible (filtered)
        /// list. `/`-search over project name + path (parity with the web).
        list: SearchableList,
    },
    /// `manage-projects`' second step: one project's actions.
    ProjectActions(ProjectActionsPrompt),
    /// The read-only Project info screen, a Report.
    ProjectInfo(ProjectInfoPrompt),
    /// The Change base branch picker. Boxed: it carries the branch listing.
    ChangeBaseBranch(Box<ChangeBaseBranchPrompt>),
    /// The Change base branch confirmation, over the picker it came from.
    ConfirmChangeBaseBranch(Box<ConfirmChangeBaseBranchPrompt>),
    PickProjectWorktree(PickProjectWorktreePrompt),
    /// The worktree manager: the manual override for removing a worktree and its
    /// branch.
    ManageWorktrees(ManageWorktreesPrompt),
    /// The manager's removal confirmation. Boxed because it carries the list it
    /// came from, and a big variant would inflate every `PromptState`.
    ConfirmDeleteWorktree(Box<ConfirmDeleteWorktreePrompt>),
    /// A left-over folder's actions, opened from the manager. Boxed for the
    /// same reason.
    LeftoverFolderActions(Box<LeftoverFolderActionsPrompt>),
    /// The actions of one of the person's own worktrees, opened from the
    /// manager. Boxed for the same reason.
    OwnWorktreeActions(Box<OwnWorktreeActionsPrompt>),
    /// The confirmation of a left-over folder's delete, over its action list.
    ConfirmDeleteLeftoverFolder(Box<ConfirmDeleteLeftoverFolderPrompt>),
    KillRunning(KillRunningPrompt),
    ConfirmKillRunning(ConfirmKillRunningPrompt),
    /// A worktree kept for the programs in it: stop them and delete it, or keep it.
    StopPrograms(Box<StopProgramsPrompt>),
    ConfigReloadFailed {
        error: String,
        recover_old_config: bool,
        focus: ConfigReloadFailedFocus,
        /// First visible row of the validation error; its tail usually names the
        /// problem, so the body scrolls rather than dropping it.
        scroll: u16,
    },
    ConfirmDeleteAgent {
        session_id: String,
        /// The agent's display name, for the heading; a standalone agent has no
        /// branch.
        agent_label: String,
        /// What this delete is about, which decides whether there is a removal to
        /// offer at all.
        target: DeleteAgentTarget,
        focus: DeleteAgentFocus,
        delete_worktree: bool,
        /// The first branch box's answer, `None` while untouched; meaningful only
        /// while `delete_worktree` is set.
        delete_branch: Option<bool>,
        /// The second branch box's answer, `None` while untouched: its default
        /// is ticked only when dux can prove every other branch is its own.
        delete_other_branches: Option<bool>,
        /// What git answered about the agent's branches, which both boxes
        /// wait for: until it lands they are disabled and pin nothing.
        offer: DeleteBranchOffer,
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
    },
    ConfirmDeleteTerminal {
        terminal_id: String,
        terminal_label: String,
        /// The foreground app running in the terminal, or `None` when only the
        /// shell is; the "process will be killed" warning needs one.
        foreground_cmd: Option<String>,
        focus: ConfirmFocus, // Cancel (default) or Delete
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
        /// Set when confirming closes every tab of a terminal row, not only
        /// `terminal_id`, which is then the row's first tab.
        whole_row: Option<WholeTerminalRow>,
        /// `ForceStop` when `terminal_id` is already closing and confirming
        /// force-stops it.
        on_closing: dux_core::engine::OnClosing,
    },
    /// Close one agent tab, ending its session for good, so it defaults to Cancel;
    /// closing the slot tab hands the slot to the next tab in strip order.
    ConfirmCloseTab {
        session_id: String,
        tab_id: String,
        provider_label: String,
        /// The provider label of the tab that takes the session slot, set only
        /// when the tab being closed is the one holding it.
        promoted_label: Option<String>,
        /// Whether closing the tab will show the command that opens its conversation,
        /// read once when the dialog opens.
        on_close: dux_core::conversation::ConversationOnClose,
        focus: ConfirmFocus, // Cancel (default) or Close
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
        /// `ForceStop` when the tab is already closing and confirming
        /// force-stops its program.
        on_closing: dux_core::engine::OnClosing,
    },
    /// Stop one running agent tab, leaving it dormant in the strip. Whether it is
    /// the last running tab is captured on open, because the dialog promises it.
    ConfirmStopTab {
        session_id: String,
        tab_id: String,
        provider_label: String,
        /// Stopping it detaches the agent, because no other tab of it runs.
        last_running: bool,
        focus: ConfirmFocus, // Cancel (default) or Stop
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
    },
    /// Ask the selected agent to shut down and leave it Detached, so it defaults
    /// to Cancel. The label and grace are captured when the dialog opens.
    ConfirmDetachAgent {
        session_id: String,
        label: String,
        grace_seconds: u64,
        /// How many of the agent's tabs are running, so the body can say several
        /// conversations end at once.
        live_tabs: usize,
        focus: ConfirmFocus, // Cancel (default) or Detach
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
    },
    /// The way out of a working copy the agent deleted from under itself; what it
    /// promises is captured when the dialog opens.
    ConfirmRecreateWorkingCopy {
        session_id: String,
        worktree_path: std::path::PathBuf,
        branch_name: String,
        source_branch: String,
        /// Whether this agent's provider resumes its conversation in the same
        /// directory.
        conversation_resumes: bool,
        /// The tabs running in the directory that is gone, or the slot tab
        /// alone when none is: what the body says about them differs per CLI.
        running_tabs: dux_core::working_copy::RunningTabs,
        /// The providers of the running tabs the restart checkbox would
        /// restart, one per tab. Empty means the dialog has no checkbox.
        restart_offer: Vec<String>,
        /// The restart checkbox, ticked by default whenever it is offered.
        restart_tabs: bool,
        focus: RecreateWorkingCopyFocus,
        /// Who confirming would cut off, named once the guard refuses it. Only
        /// a ticked restart stops anything, so only it can be refused.
        attached: Vec<dux_core::attachments::Blocker>,
    },
    /// Asked before "check out the default branch" runs anything: the checkout
    /// moves HEAD and makes the default the branch new worktrees start from.
    ConfirmCheckoutDefaultBranch {
        project_id: String,
        project_name: String,
        stored_base: Option<String>,
        focus: ConfirmFocus, // Cancel (default) or Check out
        /// The project action list this was opened from; a cancel steps back
        /// to it.
        return_to: Option<Box<ProjectActionsPrompt>>,
    },
    /// Asked before `delete-project` runs: the cascade deletes every agent and
    /// removes its worktree. `agent_count` is re-checked before deleting.
    ConfirmDeleteProject {
        project_id: String,
        project_name: String,
        /// The count the dialog last painted.
        agent_count: usize,
        focus: ConfirmFocus, // Cancel (default) or Delete
        /// The project action list this was opened from; a cancel steps back
        /// to it.
        return_to: Option<Box<ProjectActionsPrompt>>,
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
        /// Every agent worktree the cascade removes, each with its
        /// uncommitted-file count once a worker has read it.
        worktree_files: Vec<ProjectWorktreeFiles>,
    },
    /// Asked before `remove-project` runs anything: the project leaves dux and
    /// every worktree stays on disk.
    ConfirmRemoveProject {
        project_id: String,
        project_name: String,
        agent_count: usize,
        /// The target is an orphaned group rather than a project: confirming clears
        /// those agents' records through the core cascade.
        orphaned: bool,
        focus: ConfirmFocus, // Cancel (default) or Remove
        /// The project action list this was opened from; a cancel steps back
        /// to it.
        return_to: Option<Box<ProjectActionsPrompt>>,
        /// Who confirming would cut off, named once the guard refuses it.
        attached: Vec<dux_core::attachments::Blocker>,
    },
    ConfirmQuit {
        agent_count: usize,
        terminal_count: usize,
        /// Everybody else a quit would cut off, named in the dialog.
        attached: Vec<dux_core::attachments::Blocker>,
        focus: ConfirmFocus, // Cancel (default) or Quit
    },
    ConfirmDiscardFile {
        file_path: String,
        /// A folded folder is deleted whole, so the dialog names it as a folder
        /// with its file count; this decides only the wording.
        kind: dux_core::model::ChangedFileKind,
        /// True for a dux-created standalone folder with no git repository:
        /// Discard permanently deletes the entry from disk instead of running git.
        plain_folder: bool,
        /// What the row said the discard would do: a file git does not track is
        /// deleted, a tracked one restored. It spells this dialog's sentence;
        /// the discard's worker re-derives it from live git status, since an
        /// agent may be mutating the worktree.
        fate: DiscardFileFate,
        focus: ConfirmFocus, // Cancel (default) or Discard
    },
    /// Shown when adding a repo with no commits yet: confirming creates an empty
    /// initial commit so it can back worktrees, then registers the project.
    ConfirmCreateInitialCommit {
        /// Absolute, validated path of the repo being added.
        path: String,
        /// Display name entered by the user (empty → derived from the path).
        name: String,
        focus: ConfirmFocus, // Cancel (default) or Create & Add
    },
    RenameSession {
        session_id: String,
        input: TextInput,
        rename_branch: bool,
        focus: RenameSessionFocus,
        /// Whether this agent's name is also a git branch name; false for a
        /// standalone agent, which has no branch checkbox to rename.
        branch_named: bool,
        /// The open pull request dux knows for the branch, which a branch
        /// rename leaves on the old name.
        open_pr: Option<u64>,
        /// Whether the branch has a pushed copy, which a branch rename also
        /// leaves on the old name. False until the background probe answers.
        pushed: bool,
    },
    PullRequestInput {
        /// `None` from the global command, where the reference leads and dux
        /// resolves the project; `Some` from a project's own menu.
        project: Option<Project>,
        input: TextInput,
        focus: PullRequestInputFocus,
    },
    /// Attach (pin) a GitHub pull request to an existing agent session. It has one
    /// control, so there is no focus enum: there is nowhere for focus to move.
    AttachPullRequestInput {
        session_id: String,
        /// The Pull requests modal it was opened from, which the close key
        /// returns to as it was.
        back: PullRequestsPrompt,
        input: TextInput,
    },
    /// Show, order, attach and hide an agent's pull requests, a picker whose
    /// other keys come from the `PullRequestList` bindings.
    PullRequests(PullRequestsPrompt),
    /// Name a standalone agent, in a new folder or one picked in the browser.
    /// One single-line field, so Enter submits; closing it creates nothing.
    NameStandaloneAgent {
        /// Where the agent runs.
        folder: StandaloneFolder,
        input: TextInput,
        /// The pet name box, shown only for [`StandaloneFolder::New`]: in a
        /// picked folder an empty name means the folder's own.
        randomize_name: bool,
        randomized_name: Option<String>,
        focus: NameStandaloneAgentFocus,
    },
    /// Clone a repository as a new project and start an agent on it: several
    /// single-line fields and a checkbox, so Enter submits from any control.
    CloneProject {
        address: TextInput,
        /// Filled from `start_folder` and the address's repository name until
        /// the user edits it, after which it is theirs.
        destination: TextInput,
        destination_edited: bool,
        /// The folder the default destination is built in: the add-project
        /// browser's start directory.
        start_folder: PathBuf,
        agent_name: TextInput,
        randomize_name: bool,
        randomized_name: Option<String>,
        focus: CloneProjectFocus,
        /// Set when the form was opened for a pull request no project has the
        /// repository of; see [`PullRequestClone`].
        pull_request: Option<Box<PullRequestClone>>,
    },
    NameNewAgent {
        request: CreateAgentRequest,
        input: TextInput,
        randomize_name: bool,
        randomized_name: Option<String>,
        /// Whether the new worktree copies uncommitted changes; only surfaced for
        /// `CreateAgentRequest::NewProject`.
        copy_changes: bool,
        /// Shown under the copy box while it is ticked: the agent would start from the
        /// local branch, behind origin, so the changes can be copied.
        copy_start_warning: Option<dux_core::prose::Prose>,
        /// How many files the copy would carry from the project checkout, which the copy box
        /// names; `None` until a worker has counted them, or when it could not.
        uncommitted_files: Option<u32>,
        /// Set when a pull-request create was refused for want of agreement to
        /// a review copy; see [`ReviewCopyQuestion`].
        review_copy: Option<ReviewCopyQuestion>,
        focus: NameNewAgentFocus,
    },
    PickEditor {
        session_label: String,
        worktree_path: String,
        editors: Vec<DetectedEditor>,
        selected: usize,
    },
    EditMacros {
        entries: Vec<(String, String, MacroSurface)>,
        selected: usize,
        editing: Option<MacroEditState>,
        pending_delete: Option<PendingMacroDelete>,
    },
    /// The add-project pre-flight for a repository on a non-default branch.
    ConfirmNonDefaultBranch {
        add: PendingProjectAdd,
        current_branch: String,
        kind: BranchWarningKind,
        focus: ConfirmNonDefaultBranchFocus,
        /// When true and `kind == Known`, dux switches the source repo to its
        /// default branch before registering the project.
        checkout_default: bool,
    },
    ConfirmUseExistingBranch {
        request: CreateAgentRequest,
        branch_name: String,
        location: crate::git::BranchLocation,
        focus: ConfirmFocus, // Cancel (default) or Use Existing
    },
    DebugInput {
        lines: Vec<Line<'static>>,
        scroll_offset: u16,
    },
    ResourceMonitor {
        rows: Vec<ResourceStats>,
        scroll_offset: u16,
        selected_row: usize,
        expanded: HashSet<u32>,
        last_refresh: Instant,
        /// Whether the most recent sample re-established its CPU baseline, and so
        /// covers the short window; it drives the `~` marker. A per-sample fact.
        cpu_window: CpuWindow,
    },
}

/// How long the window behind a resource sample's CPU figures was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CpuWindow {
    /// The collector re-baselined, so the figures cover a short window.
    Short,
    /// The figures cover the normal poll interval.
    Full,
}

#[derive(Clone, Debug)]
pub(crate) enum VisualRow {
    /// Index into the `ResourceStats` rows vec.
    Parent(usize),
    /// (parent row index, child index within that parent's `children`).
    Child(usize, usize),
}

pub(crate) fn build_visual_rows(rows: &[ResourceStats], expanded: &HashSet<u32>) -> Vec<VisualRow> {
    let mut visual = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        visual.push(VisualRow::Parent(i));
        if let Some(pid) = row.pid
            && expanded.contains(&pid)
        {
            for (j, _) in row.children.iter().enumerate() {
                visual.push(VisualRow::Child(i, j));
            }
        }
    }
    visual
}

pub(crate) fn project_worktree_visual_rows(
    entries: &[ProjectWorktreeEntry],
    listing: Listing,
    error: Option<&str>,
) -> Vec<ProjectWorktreeVisualRow> {
    if listing == Listing::Loading {
        return vec![ProjectWorktreeVisualRow::Empty(
            "Loading project worktrees...".to_string(),
        )];
    }
    if let Some(error) = error {
        return vec![ProjectWorktreeVisualRow::Empty(format!(
            "Could not load worktrees: {error}"
        ))];
    }

    let available = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_selectable())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let project_checkout = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_project_checkout())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    // A worktree dux cannot tell who made is no agent's to have, so it is
    // listed under its own heading, never among those that have an agent.
    let unknown = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.maker_doubt().is_some() && !entry.is_project_checkout())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let (held, unavailable): (Vec<usize>, Vec<usize>) = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            !entry.is_selectable() && !entry.is_project_checkout() && entry.maker_doubt().is_none()
        })
        .map(|(index, _)| index)
        .partition(|index| entries[*index].holder.is_some());

    let mut rows = Vec::new();
    rows.push(ProjectWorktreeVisualRow::Header("Available Worktrees"));
    if available.is_empty() {
        // The note points at the agent-held section only when it is drawn.
        let message = if held.is_empty() {
            "No available worktrees."
        } else {
            "No available worktrees. Worktrees that already have agents are shown below."
        };
        rows.push(ProjectWorktreeVisualRow::Empty(message.to_string()));
    } else {
        rows.extend(available.into_iter().map(ProjectWorktreeVisualRow::Entry));
    }
    if !unknown.is_empty() {
        rows.push(ProjectWorktreeVisualRow::Header(UNKNOWN_MAKER_HEADING));
        rows.extend(unknown.into_iter().map(ProjectWorktreeVisualRow::Entry));
    }
    if !held.is_empty() {
        rows.push(ProjectWorktreeVisualRow::Header("Already Has Agent"));
        rows.extend(held.into_iter().map(ProjectWorktreeVisualRow::Entry));
    }
    // Each of these rows says why, in the engine's words.
    if !unavailable.is_empty() {
        rows.push(ProjectWorktreeVisualRow::Header("Unavailable"));
        rows.extend(unavailable.into_iter().map(ProjectWorktreeVisualRow::Entry));
    }
    if !project_checkout.is_empty() {
        rows.push(ProjectWorktreeVisualRow::Header("Project Checkout"));
        rows.extend(
            project_checkout
                .into_iter()
                .map(ProjectWorktreeVisualRow::Entry),
        );
    }
    rows
}

/// The heading over the worktrees dux cannot tell who made, in both lists.
const UNKNOWN_MAKER_HEADING: &str = "dux Cannot Tell Who Made These";

/// The manager's rows: removable worktrees, the person's own, those dux cannot
/// tell who made that it does not remove, then held and being-removed ones and
/// left-over folders; attached rows are listed so their absence is explained.
pub(crate) fn manage_worktree_visual_rows(
    entries: &[dux_core::worktree_manager::ManagedWorktree],
    others: &[ProjectWorktreeEntry],
    leftovers: &[dux_core::leftover_folders::LeftoverFolder],
    listing: Listing,
    error: Option<&str>,
) -> Vec<ManageWorktreeVisualRow> {
    if listing == Listing::Loading {
        return vec![ManageWorktreeVisualRow::Empty(
            "Listing the project's worktrees...".to_string(),
        )];
    }
    if let Some(error) = error {
        return vec![ManageWorktreeVisualRow::Empty(format!(
            "Could not list worktrees: {error}"
        ))];
    }
    let removable = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_removable())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    // A worktree dux made that this project's manager does not remove is listed
    // apart, each row saying why.
    let (held, not_here): (Vec<usize>, Vec<usize>) = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.is_removable() && !entry.being_removed)
        .map(|(index, _)| index)
        .partition(|index| entries[*index].removed_here());
    // A worktree whose agent was just deleted is already being removed, so it is
    // neither free nor held and cannot be removed twice.
    let being_removed = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.being_removed)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();

    let mut rows = vec![ManageWorktreeVisualRow::Header("Removable Worktrees")];
    if removable.is_empty() {
        rows.push(ManageWorktreeVisualRow::Empty(
            "No removable worktrees. dux manages nothing here that an agent is not holding."
                .to_string(),
        ));
    } else {
        rows.extend(removable.into_iter().map(ManageWorktreeVisualRow::Entry));
    }
    let (unknown, own): (Vec<usize>, Vec<usize>) =
        (0..others.len()).partition(|index| others[*index].maker_doubt().is_some());
    if !own.is_empty() {
        rows.push(ManageWorktreeVisualRow::Header("Your Own Worktrees"));
        rows.extend(own.into_iter().map(ManageWorktreeVisualRow::Other));
    }
    if !unknown.is_empty() {
        rows.push(ManageWorktreeVisualRow::Header(UNKNOWN_MAKER_HEADING));
        rows.extend(unknown.into_iter().map(ManageWorktreeVisualRow::Other));
    }
    if !held.is_empty() {
        // A busy row (a create, a deleted agent's CLI still stopping) sits here
        // too; the row's own suffix says what is using the folder.
        rows.push(ManageWorktreeVisualRow::Header("Held By An Agent"));
        rows.extend(held.into_iter().map(ManageWorktreeVisualRow::Entry));
    }
    if !not_here.is_empty() {
        rows.push(ManageWorktreeVisualRow::Header(
            "Made By dux, Not Removed Here",
        ));
        rows.extend(not_here.into_iter().map(ManageWorktreeVisualRow::Entry));
    }
    if !being_removed.is_empty() {
        rows.push(ManageWorktreeVisualRow::Header("Being Removed"));
        rows.extend(
            being_removed
                .into_iter()
                .map(ManageWorktreeVisualRow::Entry),
        );
    }
    if !leftovers.is_empty() {
        rows.push(ManageWorktreeVisualRow::Header("Left Over After A Delete"));
        rows.extend((0..leftovers.len()).map(ManageWorktreeVisualRow::Leftover));
    }
    rows
}

/// The rows the manager's cursor can rest on, in screen order: removable
/// worktrees, the person's own an agent can start in, then every left-over
/// folder, a busy one included.
pub(crate) fn manager_selectable_rows(
    entries: &[dux_core::worktree_manager::ManagedWorktree],
    others: &[ProjectWorktreeEntry],
    leftovers: &[dux_core::leftover_folders::LeftoverFolder],
) -> Vec<ManagerSelection> {
    removable_worktree_indices(entries)
        .into_iter()
        .map(ManagerSelection::Worktree)
        .chain(own_startable_indices(others).map(ManagerSelection::Own))
        .chain((0..leftovers.len()).map(ManagerSelection::Leftover))
        .collect()
}

/// The person's own worktrees among `others` an agent can start in.
pub(crate) fn own_startable_indices(
    others: &[ProjectWorktreeEntry],
) -> impl Iterator<Item = usize> + '_ {
    others
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_external() && entry.is_selectable())
        .map(|(index, _)| index)
}

pub(crate) fn removable_worktree_indices(
    entries: &[dux_core::worktree_manager::ManagedWorktree],
) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| entry.is_removable().then_some(index))
        .collect()
}

pub(crate) fn selectable_project_worktree_indices(entries: &[ProjectWorktreeEntry]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| entry.is_selectable().then_some(index))
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct MacroBarState {
    pub(crate) input: TextInput,
    pub(crate) selected: usize,
    pub(crate) previous_input_target: InputTarget,
}

#[derive(Clone, Debug)]
pub(crate) struct MacroEditState {
    pub(crate) id: Option<String>,
    pub(crate) name_input: TextInput,
    pub(crate) text_input: TextInput,
    pub(crate) surface: MacroSurface,
    pub(crate) focus: MacroEditFocus,
}

/// Which control has focus in the macro editor; every control is a focus stop,
/// declared in visual order, which is also the forward focus order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MacroEditFocus {
    /// The single-line name field; typing is immediate.
    Name,
    /// The multiline body, which needs the engage step because Enter is content
    /// here and also every modal's confirm key.
    Text,
    /// The Agent/Terminal/Both selector. Space advances it; movement keys move
    /// past it without touching its value.
    Surface,
    Cancel,
    Save,
}

impl MacroEditFocus {
    /// Visual order, which is also the forward focus order.
    pub(crate) const ORDER: [(MacroEditFocus, bool); 5] = [
        (MacroEditFocus::Name, true),
        (MacroEditFocus::Text, true),
        (MacroEditFocus::Surface, true),
        (MacroEditFocus::Cancel, true),
        (MacroEditFocus::Save, true),
    ];

    /// The next focus stop in `direction`, wrapping at both ends.
    pub(crate) fn step(self, direction: FocusStep) -> Self {
        components::focus_ring::next_focus(&Self::ORDER, self, direction)
    }

    /// Whether this stop is taking keystrokes: the name field always is, the body
    /// only once engaged, so movement keys keep working while parked on it.
    pub(crate) fn owns_keys(self, body: FieldEngagement) -> bool {
        match self {
            MacroEditFocus::Name => true,
            MacroEditFocus::Text => body == FieldEngagement::Engaged,
            MacroEditFocus::Surface | MacroEditFocus::Cancel | MacroEditFocus::Save => false,
        }
    }
}

/// Which control has focus in the `Configure*` modals: one full-text field with
/// the engage step, plus Cancel and Save, which give Enter a meaning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConfigureFieldFocus {
    /// The full-text body; unengaged it takes no keystrokes, and engaging it is
    /// an explicit act.
    #[default]
    Input,
    Cancel,
    Save,
}

impl ConfigureFieldFocus {
    /// The next focus stop in `direction`, wrapping at both ends; every stop is
    /// unconditional, but the order is declared as data through the shared ring.
    pub(crate) fn step(self, direction: FocusStep) -> Self {
        let ring: [(ConfigureFieldFocus, bool); 3] = [
            (ConfigureFieldFocus::Input, true),
            (ConfigureFieldFocus::Cancel, true),
            (ConfigureFieldFocus::Save, true),
        ];
        components::focus_ring::next_focus(&ring, self, direction)
    }
}

/// What a single file's discard will do to it, as the row that opened the
/// dialog said: a file git does not track is deleted from disk, a tracked one
/// restored to its last commit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DiscardFileFate {
    /// The file git tracks: the discard restores it to its last committed state.
    #[default]
    Restore,
    /// The file git does not track: the discard permanently deletes it.
    Delete,
}

/// Which control has focus in a two-button confirmation; a `bool` would read as a
/// checkbox rather than as focus resting on Cancel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConfirmFocus {
    /// The safe default: a confirmation opens with Cancel focused.
    #[default]
    Cancel,
    /// The committing button (Delete, Quit, Discard, Use Existing, …).
    Confirm,
}

impl ConfirmFocus {
    /// Move focus to the other button. A two-control focus ring is its own
    /// inverse, so forwards and backwards are the same step.
    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::Cancel => Self::Confirm,
            Self::Confirm => Self::Cancel,
        }
    }

    /// Whether the committing button is the one focus is on.
    pub(crate) fn is_confirm(self) -> bool {
        matches!(self, Self::Confirm)
    }

    /// The answer activating the focused button gives.
    pub(crate) fn answer(self) -> ConfirmAnswer {
        match self {
            Self::Cancel => ConfirmAnswer::Cancel,
            Self::Confirm => ConfirmAnswer::Confirm,
        }
    }
}

/// How the user answered a confirmation: with its committing button, or by
/// cancelling it (its Cancel button, Escape, or a click outside).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfirmAnswer {
    /// The committing button (Delete, Quit, Discard, Apply, …).
    Confirm,
    /// Anything that abandons the confirmation.
    Cancel,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingMacroDelete {
    pub(crate) name: String,
    pub(crate) focus: ConfirmFocus,
}

/// Where the windowed interface's keys go, in the order its key handling asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyDestination {
    /// The server log viewer.
    ServerLog,
    /// The open dialog, of this kind.
    Dialog(std::mem::Discriminant<PromptState>),
    /// The startup log viewer.
    StartupLog,
    MacroBar,
    /// The pane with focus and the input target; `program` is the pty typing goes
    /// to while keys are typed into one.
    Window {
        focus: FocusPane,
        target: InputTarget,
        program: Option<String>,
    },
}

/// Which reader takes the run loop's input on one iteration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunInputReader {
    /// The input debugger's own raw reader.
    Debugger,
    /// The raw path that forwards typing to a program.
    Forwarding,
    /// The windowed interface's, which reads events as crossterm decodes them.
    Structured,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputTarget {
    None,
    Agent,
    Terminal,
    CommitMessage,
    StartupCommand,
    /// The macro editor's multiline body is engaged for typing; its own variant
    /// so one modal's engage state is never mistaken for the other's.
    MacroText,
}

pub(crate) use dux_core::pty::ScrollDirection;

/// A position within the terminal grid (0-based row and column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TermGridPos {
    pub row: u16,
    pub col: u16,
}

/// The scroll state of a PTY grid at one instant, stamped onto a
/// [`TerminalSelection`] at drag start so its rows can be re-found later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionOrigin {
    /// `TerminalSnapshot::scrollback_offset` (alacritty's `display_offset`):
    /// how many lines above the live edge the viewport top sits.
    pub scrollback_offset: usize,
    /// `TerminalSnapshot::scrollback_total` (alacritty's `history_size`): how
    /// many lines of scrollback exist behind the viewport.
    pub scrollback_total: usize,
    /// Whether the scrollback ring was already full: the row cannot be corrected,
    /// so the selection is retired instead. Capacity is fixed at PTY spawn.
    pub history_saturated: bool,
    /// How many times the grid had been rebuilt when the origin was stamped; only
    /// meaningful alongside `history_saturated`.
    pub grid_generation: u64,
    /// The viewport dimensions the selection was recorded against. Only the width
    /// is compared: a width change reflows the grid, a height change translates.
    pub grid_size: (u16, u16),
}

/// Active text selection in the terminal viewport.
#[derive(Clone, Debug)]
pub(crate) struct TerminalSelection {
    /// Where the drag started (anchor). Fixed during drag.
    pub anchor: TermGridPos,
    /// Current end of selection. Moves during drag.
    pub end: TermGridPos,
    /// True while the mouse button is held (still dragging).
    pub dragging: bool,
    /// Grid scroll state when the drag started, so viewport rows can be translated
    /// back into it. Unused by startup-log viewers, which store wrapped line indices.
    pub origin: SelectionOrigin,
    /// The center part the selection was made in. Only that part's own switch
    /// to another pty retires it.
    pub part: CenterPart,
}

impl TerminalSelection {
    /// Returns (start, end) in reading order (top-left to bottom-right).
    pub(crate) fn ordered(&self) -> (TermGridPos, TermGridPos) {
        if self.anchor.row < self.end.row
            || (self.anchor.row == self.end.row && self.anchor.col <= self.end.col)
        {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        }
    }

    /// Returns true if the given (row, col) is within the selection.
    /// Uses line-based (not rectangular) selection semantics.
    pub(crate) fn contains(&self, row: u16, col: u16) -> bool {
        let (start, end) = self.ordered();
        if row < start.row || row > end.row {
            return false;
        }
        if start.row == end.row {
            return col >= start.col && col <= end.col;
        }
        if row == start.row {
            return col >= start.col;
        }
        if row == end.row {
            return col <= end.col;
        }
        true // middle rows are fully selected
    }

    /// Translate a live viewport row back into this selection's frame, or `None`
    /// for one that predates it; a saturated ring or scrolling region can drift.
    pub(crate) fn to_origin_row(&self, live_row: u16, now: SelectionOrigin) -> Option<u16> {
        let offset_delta =
            usize_to_i64(now.scrollback_offset) - usize_to_i64(self.origin.scrollback_offset);
        let total_delta =
            usize_to_i64(now.scrollback_total) - usize_to_i64(self.origin.scrollback_total);
        let origin_row = i64::from(live_row) - offset_delta + total_delta;
        u16::try_from(origin_row).ok()
    }

    /// [`Self::contains`] for a cell read from the live grid: the row is translated
    /// into the selection's frame first. Every PTY-grid caller uses this.
    pub(crate) fn contains_live(&self, live_row: u16, col: u16, now: SelectionOrigin) -> bool {
        match self.to_origin_row(live_row, now) {
            Some(row) => self.contains(row, col),
            None => false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MouseLayoutState {
    pub(crate) body: Rect,
    pub(crate) left: Rect,
    pub(crate) center: Rect,
    pub(crate) right: Rect,
    pub(crate) left_list: Rect,
    /// Screen row (relative to `left_list.y`) to left-item index, rebuilt each
    /// render because agent rows are two lines tall.
    pub(crate) left_row_to_item: Vec<usize>,
    /// The grid of the center part that has focus, which a press, a drag and a
    /// link test translate against.
    pub(crate) focused_term: Option<Rect>,
    /// The grid of the other center part, when the pane draws a second one; a
    /// press there moves focus to it first (see `App::focus_part_under`).
    pub(crate) other_term: Option<Rect>,
    /// The divider row between an agent and its terminal dock: dragged, it resizes
    /// the dock, and dragged to an edge it shows one part alone.
    pub(crate) dock_divider: Option<Rect>,
    /// The center pane between the header and the footer, as the dock divider
    /// measures its share against.
    pub(crate) center_stack: Option<Rect>,
    /// What the take-over card over an agent's stack covers, while it is up.
    pub(crate) card_cover: Option<Rect>,
    /// The `agent | split | term` control's words, where it is drawn.
    pub(crate) layout_control: Vec<(DockLayout, Rect)>,
    /// The dock strip's pills, where they are drawn: (terminal id, cell rect).
    pub(crate) dock_pills: Vec<(String, Rect)>,
    /// The take-over card's button, published and cleared every frame, so a click
    /// can land only on a button drawn right now.
    pub(crate) takeover_button: Option<Rect>,
    /// The dormant-tab card's "Start session" button, published and cleared per
    /// frame so a click can only land on a button being drawn.
    pub(crate) dormant_tab_button: Option<Rect>,
    /// The stopped tab's card's buttons with what each does, in order,
    /// published and cleared per frame like `dormant_tab_button`.
    pub(crate) dormant_card_acts: Vec<(Rect, dormant_card::DormantCardAct)>,
    /// The pull-request banner's painted band, published and cleared every frame;
    /// the banner fills its lane, so a press anywhere inside opens it.
    pub(crate) pr_banner: Option<Rect>,
    pub(crate) unstaged_list: Option<Rect>,
    pub(crate) staged_list: Option<Rect>,
    pub(crate) commit_area: Option<Rect>,
    pub(crate) commit_text_area: Option<Rect>,
    /// The changes list's search row, published while it is drawn so a click
    /// can put the caret in it.
    pub(crate) files_search: Option<Rect>,
}

impl MouseLayoutState {
    pub(crate) fn reset(&mut self, body: Rect, left: Rect, center: Rect, right: Rect) {
        self.body = body;
        self.left = left;
        self.center = center;
        self.right = right;
        self.left_list = Rect::default();
        self.left_row_to_item.clear();
        self.focused_term = None;
        self.other_term = None;
        self.dock_divider = None;
        self.center_stack = None;
        self.card_cover = None;
        self.layout_control.clear();
        self.dock_pills.clear();
        self.takeover_button = None;
        self.dormant_tab_button = None;
        self.dormant_card_acts.clear();
        self.pr_banner = None;
        self.unstaged_list = None;
        self.staged_list = None;
        self.commit_area = None;
        self.commit_text_area = None;
        self.files_search = None;
    }
}

/// Where the standalone picker's project chooser was drawn: its search field
/// when that is up, and its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChooserMouseLayout {
    pub(crate) input: Option<Rect>,
    pub(crate) list: Rect,
    pub(crate) items: usize,
    pub(crate) offset: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OverlayMouseLayoutState {
    pub(crate) active: OverlayMouseLayout,
    /// Outer rect of the topmost modal painted this frame, or `None`. Fails
    /// closed, so `None` means no dismissal, and last write wins for nested modals.
    pub(crate) frame: Cell<Option<Rect>>,
    /// The open Confirm dialog's body scroll; it outlives a frame while the same
    /// dialog stays on screen, and forgets itself once no Confirm body is painted.
    pub(crate) confirm_scroll: Cell<confirm_dialog::ConfirmBodyScroll>,
}

impl OverlayMouseLayoutState {
    pub(crate) fn reset(&mut self) {
        self.active = OverlayMouseLayout::None;
        self.frame.set(None);
        confirm_dialog::ConfirmBodyScroll::new_frame(&self.confirm_scroll);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayCheckboxId {
    DeleteAgentWorktree,
    /// The delete-agent dialog's "also delete the branch" box, distinct from
    /// [`Self::DeleteWorktreeBranch`], which is the worktree manager's.
    DeleteAgentBranch,
    /// The delete-agent dialog's "also delete the other branches" box.
    DeleteAgentOtherBranches,
    /// The delete-agent dialog's "also delete its folder" box.
    DeleteAgentFolder,
    DeleteWorktreeBranch,
    /// The left-over folder delete's "also delete the branch" box.
    DeleteLeftoverFolderBranches,
    RenameSessionBranch,
    NonDefaultBranchCheckoutDefault,
    NameNewAgentRandomizedPetName,
    NameNewAgentCopyChanges,
    NameNewAgentReviewCopy,
    CloneProjectRandomizedPetName,
    CloneProjectReviewCopy,
    NameStandaloneAgentRandomizedPetName,
    ConfigReloadRecoverOldConfig,
    /// The recreate-working-copy dialog's "restart the tabs" box.
    RecreateRestartTabs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OverlayCheckbox {
    pub(crate) id: OverlayCheckboxId,
    pub(crate) rect: Rect,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum OverlayMouseLayout {
    #[default]
    None,
    Help,
    Command {
        input: Rect,
        list: Rect,
        items: usize,
        offset: usize,
    },
    BrowseProjects {
        input: Option<Rect>,
        list: Rect,
        items: usize,
        offset: usize,
        /// The standalone picker's project chooser, when it is drawn.
        chooser: Option<ChooserMouseLayout>,
    },
    AddProjectFailed {
        ok_button: Rect,
    },
    AgentInfo {
        close_button: Rect,
    },
    /// The first-load modal's one-row pill buttons, and its footer address when
    /// it is drawn.
    FirstLoad {
        primary_button: Rect,
        secondary_button: Rect,
        link: Option<Rect>,
    },
    ChangeAgentProvider {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ChangeDefaultProvider {
        list: Rect,
        items: usize,
        offset: usize,
    },
    SetTailscaleMode {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ChangeProjectDefaultProvider {
        list: Rect,
        items: usize,
        offset: usize,
    },
    PickEditor {
        list: Rect,
        items: usize,
        offset: usize,
    },
    PickProjectWorktree {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ManageWorktrees {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ConfirmDeleteWorktree {
        cancel_button: Rect,
        delete_button: Rect,
        checkbox: Option<OverlayCheckbox>,
    },
    LeftoverFolderActions {
        list: Rect,
        items: usize,
        offset: usize,
    },
    OwnWorktreeActions {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ConfirmDeleteLeftoverFolder {
        cancel_button: Rect,
        delete_button: Rect,
        checkbox: Option<OverlayCheckbox>,
    },
    PickProject {
        /// The `/`-search field, published only while it is drawn, so a click
        /// can land the caret in it.
        input: Option<Rect>,
        list: Rect,
        items: usize,
        offset: usize,
    },
    ChangeTheme {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ResourceMonitor {
        list: Rect,
        items: usize,
        offset: usize,
    },
    /// The input debugger's log, whose height is what a wheel notch moves within.
    DebugInput {
        log: Rect,
    },
    StartupCommandLogs {
        // No outer `area`: it is recorded once in the state's `frame`.
        /// The filter field, published only while it is drawn.
        input: Option<Rect>,
        list: Rect,
        body: Rect,
        items: usize,
        offset: usize,
        close_button: Rect,
    },
    /// Shared by the `Configure*` modals: one full-text field, Cancel, Save.
    ConfigureStartupCommand {
        input: Rect,
        cancel_button: Rect,
        save_button: Rect,
    },
    KillRunning {
        input: Option<Rect>,
        list: Rect,
        items: usize,
        offset: usize,
        cancel_button: Rect,
        hovered_button: Rect,
        selected_button: Rect,
        visible_button: Rect,
    },
    ConfirmKillRunning {
        cancel_button: Rect,
        kill_button: Rect,
    },
    StopPrograms {
        keep_button: Rect,
        stop_button: Rect,
    },
    ConfirmDeleteAgent {
        cancel_button: Rect,
        delete_button: Rect,
        checkbox: Option<OverlayCheckbox>,
        /// The branch box, published only where it is painted and enabled: while
        /// the worktree box is ticked and git has answered.
        branch_checkbox: Option<OverlayCheckbox>,
        /// The other-branches box, published on the same terms.
        other_branches_checkbox: Option<OverlayCheckbox>,
    },
    ConfirmDeleteTerminal {
        cancel_button: Rect,
        delete_button: Rect,
    },
    ConfirmCloseTab {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ConfirmStopTab {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ConfirmDetachAgent {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ConfirmRecreateWorkingCopy {
        cancel_button: Rect,
        confirm_button: Rect,
        checkbox: Option<OverlayCheckbox>,
    },
    ConfirmCheckoutDefaultBranch {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ConfirmDeleteProject {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ConfirmChangeBaseBranch {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ProjectActions {
        list: Rect,
        items: usize,
        offset: usize,
    },
    ChangeBaseBranch {
        input: Option<Rect>,
        list: Rect,
        items: usize,
        offset: usize,
    },
    ProjectInfo {
        close_button: Rect,
    },
    ConfirmRemoveProject {
        cancel_button: Rect,
        confirm_button: Rect,
    },
    ConfirmDeleteMacro {
        cancel_button: Rect,
        delete_button: Rect,
    },
    ConfirmQuit {
        cancel_button: Rect,
        quit_button: Rect,
    },
    ConfirmDiscardFile {
        cancel_button: Rect,
        discard_button: Rect,
    },
    ConfirmCreateInitialCommit {
        cancel_button: Rect,
        create_button: Rect,
    },
    ConfirmInitRepo {
        cancel_button: Rect,
        init_button: Rect,
    },
    ConfirmNonDefaultBranch {
        cancel_button: Rect,
        add_button: Rect,
        checkbox: Option<OverlayCheckbox>,
    },
    ConfirmUseExistingBranch {
        cancel_button: Rect,
        use_button: Rect,
    },
    ConfigReloadFailed {
        close_button: Rect,
        apply_button: Rect,
        checkbox: OverlayCheckbox,
    },
    RenameSession {
        input: Rect,
        checkbox: Option<OverlayCheckbox>,
    },
    /// The create-agent-from-PR modal's single text field.
    PullRequestInput {
        input: Rect,
        /// The secondary "choose a project" action, published only when it is
        /// drawn; a control not on screen is not clickable.
        choose_project: Option<Rect>,
    },
    /// The attach-pull-request modal's single text field (its only control).
    AttachPullRequestInput {
        input: Rect,
    },
    /// The standalone-agent name modal's text field, and its pet name box and
    /// its button on to the folder browser when it is naming a new folder.
    NameStandaloneAgent {
        input: Rect,
        checkbox: Option<OverlayCheckbox>,
        use_existing: Option<Rect>,
    },
    /// The clone form's single-line fields and its random-name checkbox.
    CloneProject {
        /// Absent in pull-request mode, where the address is read-only.
        address: Option<Rect>,
        destination: Rect,
        agent_name: Rect,
        /// The random-name box; absent in pull-request mode.
        checkbox: Option<OverlayCheckbox>,
        /// The "create a review copy" box; present only while the pull-request
        /// form is asking for that agreement.
        review_copy_checkbox: Option<OverlayCheckbox>,
        /// The "choose an existing project" button; pull-request mode only.
        choose_existing: Option<Rect>,
    },
    NameNewAgent {
        input: Rect,
        checkbox: Option<OverlayCheckbox>,
        /// The "copy uncommitted changes" checkbox; present only for
        /// `CreateAgentRequest::NewProject` prompts.
        copy_checkbox: Option<OverlayCheckbox>,
        /// The "create a review copy" checkbox; present only while the prompt
        /// is asking for that agreement.
        review_copy_checkbox: Option<OverlayCheckbox>,
    },
    /// The macro list's rows; the editor on top publishes
    /// [`OverlayMouseLayout::EditMacros`] instead.
    EditMacroList {
        list: Rect,
        items: usize,
        offset: usize,
    },
    /// The Pull requests modal: a Picker, so it publishes its rows (headings
    /// included, which a click passes over) and nothing else.
    PullRequests {
        list: Rect,
        items: usize,
        offset: usize,
    },
    /// The macro editor, not the nested delete-confirm. The input rects are the
    /// fields' inner areas, and `surface_options` follows `Agent, Terminal, Both`.
    EditMacros {
        name_input: Rect,
        text_input: Rect,
        surface_options: [Rect; 3],
        cancel_button: Rect,
        save_button: Rect,
    },
}

/// The pane divider a mouse drag is resizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraggedDivider {
    Left,
    Right,
    /// Between an agent and its terminal dock in the split.
    Dock,
    Staged,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseTarget {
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
enum PromptMouseTarget {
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
    OwnWorktreeActionItem(usize),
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
    StopProgramsKeep,
    StopProgramsStop,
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

/// Whether the screen shows the windowed layout or one maximized surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneLayout {
    /// The windowed layout, with every pane on screen.
    Windowed,
    /// A fullscreen surface.
    Maximized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MouseClickTarget {
    LeftPane,
    CenterPane,
    UnstagedPane,
    StagedPane,
    CommandPalette,
    /// A row of the standalone picker's project chooser, a target of its own
    /// because the chooser shares a modal with the folder explorer.
    StandaloneChooser,
    StartupCommandInput,
    MacroTextInput,
}

/// A drag-to-reorder gesture over a sidebar row, the TUI's twin of the web
/// sidebar's drag ordering. It stays a click until the pointer reaches another row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowDragState {
    /// The item index the press landed on: the row being moved.
    pub(crate) source: usize,
    /// The agent or terminal id the press landed on: indices are not identities
    /// in a list rebuilt whenever an agent attaches, exits or arrives.
    pub(crate) source_id: LeftRow,
    /// The reorderable row the pointer is over now, or `None` over a non-target
    /// or the source row itself; a release with no hover drops nothing.
    pub(crate) hover: Option<usize>,
    /// The id in the hovered row, resolved as the pointer passes over it and kept
    /// beside the index for the same reason `source_id` is.
    pub(crate) hover_id: Option<LeftRow>,
    /// Whether the pointer has left the source row, promoting the press from a
    /// click into a drag; an unpromoted gesture reorders nothing.
    pub(crate) promoted: bool,
}

/// A strip as it was last drawn: whose it was, its tab ids, and the tab on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DrawnTabStrip {
    pub(crate) session_id: String,
    pub(crate) tabs: Vec<String>,
    pub(crate) focused: String,
}

/// Closing a whole terminal row: its id in the engine, and how many of its tabs
/// were open and closing when the dialog opened, which is what the dialog says
/// it closes and force-stops; it closes itself once either count changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WholeTerminalRow {
    pub(crate) row_id: String,
    pub(crate) open: usize,
    pub(crate) closing: usize,
}

/// Which of an agent's strips: its provider tabs or its terminal dock. A terminal
/// row's strip is a dock strip too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PillStrip {
    Tabs,
    Dock,
}

/// A drag-to-reorder gesture over a tab-strip pill: it stays a click until the
/// pointer reaches a different pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabDragState {
    /// Which strip the press landed in.
    pub(crate) strip: PillStrip,
    /// The agent, or the engine's terminal row id, whose strip it landed in.
    pub(crate) row_id: String,
    /// The pill the press picked up.
    pub(crate) source_id: String,
    /// The pill the pointer is over now, when a drop there would mean something.
    pub(crate) hover_id: Option<String>,
    /// Whether the pointer has left the pressed pill, making the press a drag.
    pub(crate) promoted: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RecentMouseClick {
    pub(crate) target: MouseClickTarget,
    pub(crate) item_index: Option<usize>,
    pub(crate) at: Instant,
}

/// What a row of the agents list is, by identity rather than by position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LeftRow {
    Agent(String),
    Terminal(String),
    InactiveToggle,
}

/// What the agent cursor was on before a rebuild.
enum LeftCursorOn {
    Row(LeftRow),
    /// No row: parked, or an empty list.
    Nothing,
    /// Not known: the list was never built, or the index is past a list that
    /// has rows, which the clamp repairs.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeftItem {
    /// An agent row (index into `engine.sessions`), with its project shown inline.
    Session(usize),
    /// A project or standalone terminal's row (index into `App::left_terminals`);
    /// an agent's own terminals live in its dock.
    Terminal(usize),
    /// The collapsible "Inactive · N" toggle between active and detached agents.
    InactiveToggle,
}

impl LeftItem {
    pub(crate) fn is_selectable(self) -> bool {
        match self {
            LeftItem::Session(_) | LeftItem::Terminal(_) | LeftItem::InactiveToggle => true,
        }
    }
}

/// The agent-list display sort mode, a pure display ordering that never rewrites
/// sessions. The stored order is the `Manual` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentSortMode {
    /// Working and needs-attention agents float to the top, a stable float, each
    /// group keeping incoming order. The default.
    Active,
    /// Most recently updated first (`Reverse(updated_at)`).
    Updated,
    /// Most recently created first (`Reverse(created_at)`).
    Created,
    /// By name (title-or-branch, case-insensitive), A to Z.
    NameAsc,
    /// By name (title-or-branch, case-insensitive), Z to A.
    NameDesc,
    /// The stored global order verbatim: the hand-placed order. The TUI's picker
    /// does not offer it, but the TUI reaches it by hand-placing a row.
    Manual,
}

impl AgentSortMode {
    /// The modes the `sort-agents` picker cycles through; `Manual` is excluded,
    /// being the result of placing a row by hand.
    pub(crate) const TUI_CYCLE: [AgentSortMode; 5] = [
        AgentSortMode::Active,
        AgentSortMode::Updated,
        AgentSortMode::Created,
        AgentSortMode::NameAsc,
        AgentSortMode::NameDesc,
    ];

    /// The shared `config.ui.agent_sort` string, read by the one rule both
    /// surfaces share; an unknown value is `Active`.
    pub(crate) fn from_config_str(s: &str) -> AgentSortMode {
        use dux_core::flat_list::FlatSortMode;
        match dux_core::config_effective::effective_agent_sort(s) {
            FlatSortMode::Active => AgentSortMode::Active,
            FlatSortMode::Updated => AgentSortMode::Updated,
            FlatSortMode::Created => AgentSortMode::Created,
            FlatSortMode::NameAsc => AgentSortMode::NameAsc,
            FlatSortMode::NameDesc => AgentSortMode::NameDesc,
            FlatSortMode::Manual => AgentSortMode::Manual,
        }
    }

    /// Map to the core ordering enum; the TUI keeps this type for labels and the
    /// cycle, while core owns only the ordering.
    pub(crate) fn to_flat_sort_mode(self) -> dux_core::flat_list::FlatSortMode {
        use dux_core::flat_list::FlatSortMode;
        match self {
            AgentSortMode::Active => FlatSortMode::Active,
            AgentSortMode::Updated => FlatSortMode::Updated,
            AgentSortMode::Created => FlatSortMode::Created,
            AgentSortMode::NameAsc => FlatSortMode::NameAsc,
            AgentSortMode::NameDesc => FlatSortMode::NameDesc,
            AgentSortMode::Manual => FlatSortMode::Manual,
        }
    }

    /// The `config.ui.agent_sort` string for this mode (the shared wire value).
    pub(crate) fn as_config_str(self) -> &'static str {
        match self {
            AgentSortMode::Active => "active",
            AgentSortMode::Updated => "updated",
            AgentSortMode::Created => "created",
            AgentSortMode::NameAsc => "name",
            AgentSortMode::NameDesc => "name_desc",
            AgentSortMode::Manual => "manual",
        }
    }

    /// The next mode in the TUI cycle. If the current mode is not in the cycle
    /// (i.e. `Manual`, which the TUI never offers), start the cycle at `Active`.
    pub(crate) fn next_in_tui_cycle(self) -> AgentSortMode {
        match Self::TUI_CYCLE.iter().position(|m| *m == self) {
            Some(i) => Self::TUI_CYCLE[(i + 1) % Self::TUI_CYCLE.len()],
            None => AgentSortMode::Active,
        }
    }
}

/// The startup and reload warning for a `[ui] tab_reaches_agent` that leaves the
/// typeable center pane with no keyboard way out; `None` in every healthy case.
pub(crate) fn tab_reaches_agent_trap_warning(
    bindings: &RuntimeBindings,
    config: &Config,
) -> Option<String> {
    bindings
        .typeable_center_traps_focus(if config.ui.tab_reaches_agent {
            crate::keybindings::TabKey::ReachesAgent
        } else {
            crate::keybindings::TabKey::MovesPanes
        })
        .then(|| {
            format!(
                "Tab reaches the agent in the center pane, but {}",
                crate::keybindings::NO_PANE_CHORD_ADVICE
            )
        })
}

/// The startup and reload warning about the bindings: the typeable-pane trap and
/// every newer default that starts unbound, joined on one line.
pub(crate) fn key_bindings_warning(bindings: &RuntimeBindings, config: &Config) -> Option<String> {
    let mut parts: Vec<String> = tab_reaches_agent_trap_warning(bindings, config)
        .into_iter()
        .collect();
    parts.extend(crate::keybindings::late_default_warnings(&config.keys));
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Build the flat left-pane list, wrapping core's ordered rows into `LeftItem`s
/// and inserting the Inactive toggle. Neither input slice is mutated.
pub(crate) fn build_left_items(
    sessions: &[AgentSession],
    terminals: &[dux_core::flat_list::TerminalRowFacts<'_>],
    tail: InactiveTail,
    sort_mode: AgentSortMode,
    facts: &dux_core::flat_list::AgentRowFacts<'_>,
    terminal_visible: &dyn Fn(usize) -> bool,
    search_match: &dyn Fn(usize) -> dux_core::agent_search::AgentMatch,
) -> (Vec<LeftItem>, ListSearchOrder) {
    // The ordering is core's `flat_list::order_rows`; this surface only wraps.
    let mut order = dux_core::flat_list::order_rows(
        sessions,
        terminals,
        sort_mode.to_flat_sort_mode(),
        facts,
        terminal_visible,
    );
    // Agents found only through a pull request's repository move after the
    // rest, and each group keeps the order above.
    let main_moved = dux_core::agent_search::rank_by_match(&mut order.main, |row| match row {
        dux_core::flat_list::FlatRow::Agent(index) => search_match(*index),
        dux_core::flat_list::FlatRow::Terminal(_) => dux_core::agent_search::AgentMatch::Direct,
    });
    let tail_moved =
        dux_core::agent_search::rank_by_match(&mut order.inactive, |index| search_match(*index));

    let mut items: Vec<LeftItem> = order
        .main
        .into_iter()
        .map(|row| match row {
            dux_core::flat_list::FlatRow::Agent(index) => LeftItem::Session(index),
            dux_core::flat_list::FlatRow::Terminal(index) => LeftItem::Terminal(index),
        })
        .collect();
    if !order.inactive.is_empty() {
        items.push(LeftItem::InactiveToggle);
        if tail == InactiveTail::Expanded {
            items.extend(order.inactive.into_iter().map(LeftItem::Session));
        }
    }
    let search_order = if main_moved || tail_moved {
        ListSearchOrder::Rearranged
    } else {
        ListSearchOrder::Usual
    };
    (items, search_order)
}

mod attachment_presence;
mod background_server;
pub(crate) use background_server::BackgroundServerStart;
mod center;
// `pub(crate)` for its width helpers alone: the diff wrapper must measure a CJK
// glyph exactly as the pane's own wrapper does.
mod changes_tree;
mod closing;
pub(crate) mod components;
mod confirm_dialog;
mod debug_input;
mod dock;
mod dormant_card;
mod first_load;
mod keys;
mod kill_running;
mod loading;
mod macros;
pub(crate) mod modal;
mod mouse_events;
mod mouse_targets;
mod overlay_dismiss;
mod palette;
mod paste;
mod pr_clone;
mod prompt_router;
mod pull_requests;
pub(crate) use pr_clone::{PrCloneAwaiting, PrCloneFolderAnswer, PullRequestClone};
#[cfg(test)]
pub(crate) use pr_clone::{PrFolder, PrReviewQuestion};
#[cfg(test)]
mod input_handover_tests;
mod project_actions;
mod project_browser;
mod pty_ownership;
mod raw_forward;
mod redraw;
pub(crate) use redraw::RedrawGate;
#[cfg(test)]
mod ellipsis_rows;
#[cfg(test)]
mod hint_lines;
#[cfg(test)]
mod name_chip_dialogs;
mod no_branch_notice;
mod once_notices;
#[cfg(test)]
mod picker_lists;
#[cfg(test)]
mod plain_folder_tests;
#[cfg(test)]
mod provider_warning_tests;
mod render;
mod reorder;
mod resize;
mod row_card;
mod row_changes;
mod scrollback;
mod selection;
mod sessions;
mod settings;
mod sidebar;
mod standalone_chooser;
mod startup_log;
mod stop_programs;
mod tab_reorder;
mod terminal_links;
mod terminal_row_tabs;
#[cfg(test)]
mod test_support;
pub(crate) mod text_input;
pub(crate) mod ui_jobs;
mod workers;
mod worktree_manager;

// Re-export the wordmark so the server status screen can reuse it.
pub(crate) use render::ASCII_LOGO;

pub(crate) use first_load::{FirstLoadButton, FirstLoadPrompt, NotesFetched};

/// Seed a freshly booted status line: the orientation message, pinned, and the
/// theme warning over it. Every boot path uses it, so they cannot drift.
fn boot_status(
    clear_after: Duration,
    live: dux_core::statusline::LiveStatusKeys,
    orientation: impl Into<String>,
    trap_warning: Option<String>,
    log_warning: Option<String>,
    theme_warning: Option<String>,
    socket_warning: Option<String>,
) -> KeyedStatusController {
    // The engine's live-key set lets the line tell a slow operation from an
    // abandoned one; without it every busy times out after twenty seconds.
    let mut status = KeyedStatusController::with_clear_after(clear_after).with_live_keys(live);
    status.set(Instant::now(), None, StatusTone::Info, orientation.into());
    status.pin();
    // The pane-chord trap expires like any warning; the theme warning outranks it.
    if let Some(message) = trap_warning {
        status.set(Instant::now(), None, StatusTone::Warning, message);
    }
    // The log stays unopened until dux starts again, so it holds the line.
    if let Some(message) = log_warning {
        status.set(Instant::now(), None, StatusTone::Warning, message);
        status.pin();
    }
    if let Some(message) = theme_warning {
        status.set(Instant::now(), None, StatusTone::Warning, message);
        status.pin();
    }
    // True until dux starts again, so it holds the line.
    if let Some(message) = socket_warning {
        status.set(Instant::now(), None, StatusTone::Warning, message);
        status.pin();
    }
    status
}

impl App {
    /// Bootstrap the TUI. The caller must have resolved `paths`, created its
    /// directories and acquired the single-instance lock.
    #[expect(
        clippy::too_many_lines,
        reason = "the boot steps in the order they must run, then one field initializer per Engine field"
    )]
    pub(crate) fn bootstrap_with_lock(
        paths: DuxPaths,
        mut single_instance_lock: SingleInstanceLock,
    ) -> Result<Self> {
        let _quiet = dux_core::folder_wait::ask_nothing();
        let mut config = ensure_config(&paths)?;

        let log_warning = logger::init(&config.logging, &paths);
        logger::info("bootstrapping dux");

        if let Err(msg) = validate_keys(&config.keys) {
            crate::line_to_stderr(format_args!(
                "Configuration error in {}: {msg}",
                paths.config_path.display()
            ));
            std::process::exit(1);
        }
        let bindings = RuntimeBindings::from_keys_config(&config.keys);
        let interactive_patterns = bindings.interactive_byte_patterns();

        // Bound with the lock held and the config accepted; dux starts without it.
        let paths = paths.with_control_socket(&config.server.control_socket);
        let socket_warning =
            dux_core::control_socket::open(&mut single_instance_lock, &paths.socket_path);

        // SIGWINCH, so resizes are seen during interactive mode too, and the
        // shutdown handlers, so agents wind down instead of being hard-killed.
        let signals = register_signal_handles()?;

        let session_store = SessionStore::open(&paths.sessions_db_path)?;
        sync_config_projects_with_store(&mut config, &paths, &session_store)?;
        let mut start_folders = dux_core::engine::StartFolders::default();
        let projects = dux_core::project_browser::load_projects_at_start(
            &session_store.load_projects()?,
            &session_store.load_project_created_ats()?,
            &config,
            &mut start_folders,
        );
        persist_runtime_projects_to_config_and_store(
            &projects,
            &mut config,
            &paths,
            &session_store,
        )?;
        let sessions = session_store.load_sessions()?;
        let agent_tabs = session_store.load_extra_agent_tabs()?;
        let slot_tab_positions = session_store.load_slot_tab_positions()?;
        let tabs_wanted_running = session_store.load_tabs_wanted_running()?;
        let slot_tab_created_ms = session_store.load_slot_tab_created_ms()?;
        let (worker_tx, worker_rx) = mpsc::channel();
        let watched_worktree: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let branch_sync_sessions = Arc::new(Mutex::new(Vec::new()));
        let pr_sync_sessions = Arc::new(Mutex::new(Vec::new()));
        let pr_sync: Arc<dux_core::engine::PrSyncControl> = Arc::new(PrSyncControl::default());
        let has_active_processes = Arc::new(AtomicBool::new(false));
        let initial_status = format!(
            "Press {} to add a project, {} to create an agent, {} for help.",
            bindings.label_for(Action::OpenProjectBrowser),
            bindings.label_for(Action::NewAgent),
            bindings.label_for(Action::ToggleHelp),
        );
        let (theme, theme_warning) = crate::theme::load_or_fallback(&config.ui.theme, &paths);
        let live_status_keys = dux_core::statusline::LiveStatusKeys::default();
        let status = boot_status(
            Duration::from_secs(u64::from(config.ui.status_clear_seconds)),
            live_status_keys.clone(),
            initial_status,
            key_bindings_warning(&bindings, &config),
            log_warning,
            theme_warning,
            socket_warning,
        );
        let gh_integration_val = config.ui.github_integration;
        let config_writer = dux_core::config_queue::ConfigWriteQueue::with_status_lane(
            paths.config_path.clone(),
            worker_tx.clone(),
            &config,
        );
        let conversations = dux_core::engine::ConversationRuntime::restored(&session_store);
        let real_folders = dux_core::engine::RealFolders::restored(&session_store);
        let engine = Engine {
            config,
            paths,
            session_store,
            projects,
            sessions,
            staged_files: Vec::new(),
            unstaged_files: Vec::new(),
            changed_files_revision: 0,
            terminal_counter: 0,
            github_integration_enabled: gh_integration_val,
            single_instance_lock,
            surface_kind: dux_core::term_identity::SurfaceKind::Tui,
            resource_collector: Arc::default(),
            host_env: dux_core::term_identity::HostEnvProbe::from_env(),
            worker_tx,
            worker_rx,
            config_writer,
            surface: Box::new(crate::TuiConfigSurface),
            reloading: false,
            command_applies: 0,
            deferred_commands: Vec::new(),
            reload_guard: None,
            reload_origin: ReloadOrigin::default(),
            reloaded_projects: None,
            providers: HashMap::new(),
            running_provider_pins: HashMap::new(),
            pinned_provider_configs: HashMap::new(),
            missing_provider_warnings: dux_core::engine::MissingProviderWarnings::default(),
            launched_drop_paste: HashMap::default(),
            companion_terminals: HashMap::new(),
            terminal_rows: dux_core::model::TerminalRows::default(),
            agent_tabs: agent_tabs
                .into_iter()
                .map(|t| (TabId::new(t.id.clone()), t))
                .collect(),
            slot_tab_positions,
            slot_tab_created_ms,
            terminating_ptys: Vec::new(),
            process_registry: AgentProcessRegistry::default(),
            removal_workers: Vec::new(),
            pending_group_removals: Vec::new(),
            pending_folder_removals: Vec::new(),
            pending_detachments: Vec::new(),
            pending_closes: Vec::new(),
            pending_tab_restarts: Vec::new(),
            project_writes_in_flight: 0,
            unsaved_branch_drifts: std::collections::HashMap::new(),
            gh_status: crate::model::GhStatus::Unknown,
            gh_probe: GhProbeState::default(),
            provider_commands: dux_core::engine::ProviderCommandProbe::default(),
            agent_prs: std::collections::HashMap::new(),
            pr_prefs: std::collections::HashMap::new(),
            pr_prefs_retry_at: None,
            pr_unsaved: std::collections::HashSet::new(),
            branch_histories: std::collections::HashMap::new(),
            pr_revision: std::collections::HashMap::new(),
            branch_sync_sessions,
            pr_sync_sessions,
            pr_sync,
            pr_poll_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pr_poll_inactive_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pr_inactive_sessions: HashSet::default(),
            pr_inactive_sweep_at: Arc::default(),
            pr_return_checks_owed: HashSet::default(),
            pr_branch_asks: HashMap::default(),
            pr_own_repos: HashMap::default(),
            checkout_repos: HashMap::default(),
            pr_branch_checks_owed: HashSet::default(),
            branch_sync_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            branch_sync_wait: Arc::new(BranchSyncWait::default()),
            pr_backoff: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            resume_fallback_candidates: HashMap::new(),
            resumed_tab_runs: HashSet::new(),
            tabs_wanted_running,
            conversations,
            real_folders,
            start_folders,
            pending_deletions: HashSet::new(),
            folder_repo_statuses: HashMap::new(),
            folder_looks: dux_core::engine::FolderLooks::default(),
            no_branch_checked_out: std::collections::HashSet::new(),
            replaced_worktrees: std::collections::HashSet::new(),
            unread_worktrees: std::collections::HashSet::new(),
            changed_files_failures: ChangedFilesFailures::default(),
            closing_sessions: HashSet::new(),
            deletion_busy_messages: HashMap::new(),
            watched_worktree: Arc::clone(&watched_worktree),
            changed_files_refresh: Arc::default(),
            watched_session_id: None,
            has_active_processes,
            serve_memory: Arc::default(),
            current_origin: dux_core::statusline::StatusScope::All,
            in_flight: HashSet::new(),
            rename_expected: std::collections::HashMap::new(),
            pr_last_checked: HashMap::new(),
            changed_files_poller_started: AtomicBool::new(false),
            branch_sync_worker_started: AtomicBool::new(false),
            pty_activity: HashMap::new(),
            terminal_activity_at: HashMap::new(),
            pty_input: HashMap::new(),
            pty_pointer: HashMap::new(),
            pty_used: HashSet::new(),
            needs_attention: HashSet::new(),
            reported_tabs: HashMap::new(),
            failed_tab_runs: HashMap::new(),
            pty_progress: HashMap::new(),
            agent_viewed: HashMap::new(),
            last_foreground_refresh: None,
            pending_web_checkout_ops: HashMap::new(),
            pending_web_project_saves: std::collections::HashSet::new(),
            late_config_saves: dux_core::engine::LateConfigSaves::default(),
            pending_change_base_ops: HashMap::new(),
            pending_web_add_project_ops: HashMap::new(),
            pending_web_pr_lookup_ops: HashMap::new(),
            clones: Clones::default(),
            pending_pr_attach_ops: HashMap::new(),
            pending_pr_refreshes: HashMap::new(),
            pending_recreate_ops: HashMap::new(),
            pending_delete_ops_web: HashMap::new(),
            pending_delete_reports_web: HashMap::new(),
            pending_create_ops: HashMap::new(),
            pending_web_launch_ops: HashMap::new(),
            live_status_keys,
            last_created_op_id: None,
            declined: None,
            operations: Operations::default(),
            operation_in_dispatch: None,
            worker_busy_key: None,
            attachments: Attachments::default(),
            dispatch_policy: None,
            deferred_operations: Vec::new(),
            deferred_policies: Vec::new(),
            created_session_by_op: HashMap::new(),
            removal_coordination: RemovalCoordination::default(),
        };
        Ok(Self::assemble(
            engine,
            bindings,
            interactive_patterns,
            signals,
            status,
            &theme,
            &SessionRestore::Restore,
        ))
    }

    /// Shared App construction for first-boot bootstrap and the post-server
    /// resume. `restore` gates whether prior sessions are relaunched.
    #[expect(clippy::too_many_lines, reason = "one field initializer per App field")]
    fn assemble(
        engine: Engine,
        bindings: RuntimeBindings,
        interactive_patterns: InteractiveBytePatterns,
        signals: SignalHandles,
        status: KeyedStatusController,
        theme: &Theme,
        restore: &SessionRestore,
    ) -> App {
        let pr_banner_at_bottom = dux_core::config_effective::effective_pr_banner_position(
            &engine.config.ui.pr_banner_position,
        ) == dux_core::config_effective::PrBannerPosition::Bottom;
        let show_diff_line_numbers = engine.config.ui.show_diff_line_numbers;
        // Seed the changes pane's hidden state from config; the runtime toggle
        // overrides it for the rest of the session.
        let right_hidden = !engine.config.ui.show_changes_pane;
        let left_width_pct = engine.config.ui.left_width_pct;
        let right_width_pct = engine.config.ui.right_width_pct;
        let terminal_dock_pct = engine.config.ui.terminal_dock_pct;
        let staged_pane_height_pct = engine.config.ui.staged_pane_height_pct;
        let commit_pane_height_pct = engine.config.ui.commit_pane_height_pct;
        let mut app = Self {
            left_width_pct,
            right_width_pct,
            terminal_dock_pct,
            staged_pane_height_pct,
            commit_pane_height_pct,
            bindings,
            engine,
            selected_left: 0,
            left_terminals: Vec::new(),
            left_terminal_rows: HashMap::new(),
            terminal_row_shown: HashMap::new(),
            dock_layouts: HashMap::new(),
            dock_active: HashMap::new(),
            stopped_layout: None,
            last_dock_strip: None,
            right_section: RightSection::Unstaged,
            files_index: 0,
            unstaged_window_start: 0,
            staged_window_start: 0,
            files_search: TextInput::new(),
            files_search_active: false,
            commit_input: TextInput::new()
                .with_multiline(4)
                .with_placeholder("Type your commit message\u{2026}"),
            pending_commit: None,
            focus: FocusPane::Left,
            center_mode: CenterMode::Agent,
            resize_mode: false,
            help_scroll: None,
            last_help_height: 0,
            last_help_lines: 0,
            last_first_load_height: 0,
            last_first_load_lines: 0,
            last_error_dialog_height: 0,
            last_error_dialog_lines: 0,
            pending_first_load: None,
            unpushed_count_rx: None,
            folder_files_rx: None,
            project_worktree_files: None,
            project_delete_worktrees: None,
            project_delete_worktrees_rx: None,
            project_delete_asked: None,
            project_delete_failed: None,
            rename_pushed_rx: None,
            pr_clone_check_rx: None,
            uncommitted_files_rx: None,
            ui_jobs: ui_jobs::UiJobs::default(),
            path_completion: PathCompletion::default(),
            browser_add: BrowserAdd::default(),
            theme_previews: None,
            diff_wrap_ask: None,
            pr_clone_awaiting: None,
            notes_fetch_rx: None,
            notes_fetch_key: None,
            release_notes_api_base: dux_core::urls::GITHUB_API_BASE,
            deferred_first_load_notes: None,
            notes_fetch_explicit_request: Arc::new(AtomicBool::new(false)),
            fullscreen_overlay: FullscreenOverlay::None,
            startup_log_viewer: None,
            server_log_viewer: None,
            status,
            missing_project_warning_gen: None,
            palette_hint_gen: None,
            palette_opened_over: PaletteOpenedOver::NotRecorded,
            prompt: PromptState::None,
            heard_stop_programs_settles: HashMap::new(),
            input_target: InputTarget::None,
            session_surface: SessionSurface::Agent,
            clipboard: Clipboard::new(),
            active_terminal_id: None,
            focused_tabs: HashMap::new(),
            host_forward_carry: Vec::new(),
            extended_keys: crate::keybindings::ExtendedKeys::Off,
            host_keys: crate::host_keys::HostKeysState::default(),
            host_forward_error_logged_at: None,
            agent_tab_regions: Vec::new(),
            pty_sizes: HashMap::new(),
            part_targets: PartTargets::default(),
            tui_launched_ptys: HashSet::default(),
            pull_request_create: None,
            standalone_create: None,
            standalone_refused: Vec::new(),
            clone_draft: None,
            macro_editor_version: None,
            pending_pty_takeover: None,
            row_card_memo: crate::app::row_card::RowCardMemo::default(),
            held_row_view: None,
            last_refused_pty_resize: None,
            scroll_mode: std::collections::HashSet::new(),
            last_diff_height: 0,
            last_diff_visual_lines: 0,
            diff_rows: None,
            theme: *theme,
            tick_count: 0,
            start_time: Instant::now(),
            refusal_blink: None,
            inactive_search_dismissed: None,
            left_items_cache: Vec::new(),
            left_search_order: ListSearchOrder::Usual,
            mouse_layout: MouseLayoutState::default(),
            overlay_layout: OverlayMouseLayoutState::default(),
            mouse_drag: None,
            dock_drag_began_pct: terminal_dock_pct,
            row_drag: None,
            tab_drag: None,
            last_tab_strip: None,
            center_mouse_forward: None,
            last_mouse_click: None,
            pressed_button: None,
            takeover_press: None,
            dormant_tab_press: None,
            dormant_card_focus: dormant_card::DormantCardFocus::default(),
            interactive_patterns,
            raw_input_parser: crate::raw_input::RawInputParser::default(),
            terminal_input: crate::terminal_input::TerminalInput::default(),
            terminal_reading: TerminalReading::Reading,
            debug_raw_input: debug_input::DebugRawInput::default(),
            raw_input_buf: Vec::new(),
            forwarding_reader_pty: None,
            raw_input_read_while_loading: false,
            last_input_reader: RunInputReader::Structured,
            paste_remainder: None,
            keys_went_to: None,
            terminal_focus: crate::focus::TerminalFocus::new(),
            macro_bar: None,
            sigwinch_flag: signals.sigwinch_flag,
            sigwinch_sig_id: signals.sigwinch_sig_id,
            resize_wake: signals.resize_wake,
            shutdown_flag: signals.shutdown_flag,
            shutdown_sig_ids: signals.shutdown_sig_ids,
            redraw: RedrawGate::default(),
            welcome_tip_index: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u128_to_usize_wrapping(d.as_millis())),
            welcome_tip_selection: usize::MAX,
            syntax_cache: Arc::new(SyntaxCache::new()),
            pending_diff: None,
            changes_tree: ChangesTreeState::default(),
            diff_request_seq: 0,
            part_snapshots: PartSnapshots::default(),
            terminal_selection: None,
            pending_link_click: None,
            pending_pr_banner_press: None,
            pr_cursors: HashMap::new(),
            last_link_open: None,
            url_opener: default_url_opener(),
            startup_log_selection: None,
            startup_log_selection_base: 0,
            pending_server_flip: None,
            drawn_ptys: Vec::new(),
            published_ptys: None,
            companion: None,
            left_rows: Vec::new(),
            tui_fallback_tabs: HashSet::default(),
            pending_background_server_start: None,
            pending_tailscale_mode_op: None,
            tailscale_answer_from: TailscaleAnswerFrom::Serve,
            reload_listener_changes: ReloadListenerChanges::default(),
            pending_persist_ops: HashMap::new(),
            pending_worktree_ops: HashMap::new(),
            pending_pr_lookup_ops: HashMap::new(),
            pending_pr_lookup_op: PrLookupWait::Nothing,
            pending_pr_reference: None,
            pending_pr_reference_op: None,
            #[cfg(test)]
            dispatched_pr_lookups: Vec::new(),
            pending_delete_ops: HashMap::new(),
            pending_reconnect_ops: HashMap::new(),
            pending_checkout_inspect_ops: HashMap::new(),
            pending_changed_files_refresh: None,
            pending_server_flip_op: None,
            pending_config_reload_op: None,
            project_list_reload: ProjectListReload::NotAsked,
            pending_branch_listing: None,
            agent_filter: None,
            #[cfg(test)]
            test_scratch_dirs: dux_core::test_scratch::ScratchDirs::new(),
            panes: PaneFlags {
                left_collapsed: false,
                right_collapsed: false,
                right_hidden,
            },
            inactive_tail: InactiveTailState {
                collapsed: true,
                overridden: false,
            },
            raw_paste: RawPaste {
                in_bracket: false,
                normalize: false,
                newlines: crate::raw_input::PasteNewlines::default(),
                program_in_paste: false,
            },
            welcome_logo: WelcomeLogo {
                visible: false,
                alt: false,
            },
            view_prefs: ViewPrefs {
                show_diff_line_numbers,
                pr_banner_at_bottom,
            },
            serving: ServingFlags {
                flip_preflight_pending: false,
                background_preflight_pending: false,
                background_wanted: false,
            },
            left_list: LeftRowsState {
                built: false,
                cursor_parked: false,
                top: 0,
                last_top: 0,
                wheel_left_cursor_at: None,
            },
            notes: OneShotNotes {
                force_redraw: false,
                companion_followup_ran: false,
                create_agent_started_here: false,
            },
        };
        // First boot relaunches prior sessions; a resume must not, since the
        // engine already owns the live providers.
        if matches!(restore, SessionRestore::Restore) {
            app.restore_sessions();
            // The first-load gate runs on a cold boot only; a flip must not re-show it.
            app.begin_first_load();
        }
        app.seed_pull_requests_from_db();
        app.rebuild_left_items();
        app.reload_changed_files();
        // A restore built the plan before anything reopened, reading every agent's record.
        if !matches!(restore, SessionRestore::Restore) {
            app.engine.update_branch_sync_sessions();
        }
        app
    }

    /// Rebuild an App around an existing engine after the web server hands it
    /// back. Its providers are live, so restoration is skipped.
    pub(crate) fn resume(engine: Engine) -> Result<Self> {
        logger::info("resuming dux TUI after the web server stopped");
        let bindings = RuntimeBindings::from_keys_config(&engine.config.keys);
        let interactive_patterns = bindings.interactive_byte_patterns();
        // A fresh App means fresh handler registrations; the previous App's were
        // removed in `into_engine`.
        let signals = register_signal_handles()?;
        let (theme, theme_warning) =
            crate::theme::load_or_fallback(&engine.config.ui.theme, &engine.paths);
        let status = boot_status(
            Duration::from_secs(u64::from(engine.config.ui.status_clear_seconds)),
            engine.live_status_keys.clone(),
            "Web server stopped. Your agents kept running, so you can reconnect to any session to pick up where it left off.",
            key_bindings_warning(&bindings, &engine.config),
            None,
            theme_warning,
            None,
        );
        Ok(Self::assemble(
            engine,
            bindings,
            interactive_patterns,
            signals,
            status,
            &theme,
            &SessionRestore::Skip,
        ))
    }

    /// Consume the App and hand back its engine for the TUI→server flip: the
    /// providers and the single-instance lock must survive it.
    pub(crate) fn into_engine(mut self) -> Engine {
        self.retire_ui_jobs();
        // Unregister this App's signal handlers so repeated flips do not pile up
        // orphaned registrations, and the server's own do not fire alongside them.
        if let Some(sig_id) = self.sigwinch_sig_id {
            signal_hook::low_level::unregister(sig_id);
        }
        if let Some(wake) = self.resize_wake.take() {
            wake.unregister();
        }
        for sig_id in self.shutdown_sig_ids {
            signal_hook::low_level::unregister(sig_id);
        }
        self.engine
    }

    /// Leave every unread byte for the surface that takes the terminal next, the
    /// start-web-server status screen.
    pub(crate) fn leave_unread_input_for_next_surface(&mut self) {
        let mut unread = self.raw_input_parser.pending().to_vec();
        self.raw_input_parser.clear();
        self.raw_input_buf.clear();
        unread.extend(self.debug_raw_input.take_partial_sequence());
        unread.extend(self.terminal_input.take_bytes());
        crate::terminal_input::leave_for_next_surface(&unread);
    }

    /// Take what the surface before this interface left unread, to read first.
    pub(crate) fn take_unread_input_from_last_surface(&mut self) {
        let left = crate::terminal_input::take_from_last_surface().take_bytes();
        self.terminal_input.give_back(&left);
    }

    pub(crate) fn run(&mut self) -> Result<RunExit> {
        let _quiet = dux_core::folder_wait::ask_nothing();
        let mode = self.begin_extended_keys();
        self.start_run_services();
        install_terminal_restore_panic_hook();
        let result = enter_tui_terminal().and_then(|mut terminal| {
            // On the alternate screen, before the input modes: the push lands
            // on that screen's own keyboard stack.
            self.negotiate_host_keys(mode);
            execute!(
                stdout(),
                EnableMouseCapture,
                EnableFocusChange,
                EnableBracketedPaste
            )?;
            Ok(self.run_loop(&mut terminal))
        });

        // Nothing is drawn from here on, so nothing here is attached.
        self.release_drawn_attachments();
        // Stop PTY forwarders while the engine and terminal screen are still owned.
        self.release_serving_on_exit();
        disable_input_modes();
        ratatui::restore();

        let result = result?;
        if matches!(result, RunExit::Quit) {
            self.shutdown_agents_gracefully();
            self.engine
                .flush_focused_tab_writes(dux_core::engine::FOCUSED_TAB_FLUSH_BOUND);
        }
        Ok(result)
    }

    /// Read `[ui] extended_keys` for this run and set dux's key handling from it.
    /// Read once per start, so the host terminal and dux always agree.
    pub(crate) fn begin_extended_keys(&mut self) -> dux_core::config::ExtendedKeysMode {
        let mode = dux_core::config::ExtendedKeysMode::parse(&self.engine.config.ui.extended_keys)
            .unwrap_or_default();
        self.host_keys.mode = mode;
        self.set_extended_keys(match mode {
            dux_core::config::ExtendedKeysMode::Off => crate::keybindings::ExtendedKeys::Off,
            dux_core::config::ExtendedKeysMode::Auto | dux_core::config::ExtendedKeysMode::On => {
                crate::keybindings::ExtendedKeys::On
            }
        });
        mode
    }

    /// Ask the host terminal for extended keys as `mode` says. The Kitty query runs
    /// on this thread before the first frame, since its answer arrives on stdin.
    fn negotiate_host_keys(&mut self, mode: dux_core::config::ExtendedKeysMode) {
        use crate::host_keys;
        self.host_keys.host = host_keys::Host::Terminal;
        self.host_keys.kitty_answer = None;
        if mode == dux_core::config::ExtendedKeysMode::Off {
            return;
        }
        let host = host_keys::verified_host(if self.engine.host_under_tmux() {
            host_keys::Host::Tmux
        } else {
            host_keys::Host::Terminal
        });
        self.host_keys.host = host;
        let under_tmux = host == host_keys::Host::Tmux;
        let kitty = (mode == dux_core::config::ExtendedKeysMode::Auto && !under_tmux).then(|| {
            let started = Instant::now();
            let query = host_keys::kitty_answer_once(&host_keys::KITTY_ANSWER, || {
                host_keys::query_kitty_on_stdin(&mut stdout(), host_keys::KITTY_QUERY_DEADLINE)
            });
            logger::debug(&format!(
                "the Kitty keyboard query answered {:?} in {} ms",
                query.answer,
                started.elapsed().as_millis()
            ));
            let answer = query.answer;
            self.take_kitty_query_input(&query.typed);
            answer
        });
        self.host_keys.kitty_answer = kitty;
        let plan = host_keys::plan(mode, host, kitty, None);
        log_host_keys_plan(&plan);
        if plan.push_kitty
            && let Err(err) = host_keys::switch_on_kitty(&mut stdout(), self.host_keys.record)
        {
            logger::warn(&format!(
                "could not switch on the Kitty keyboard protocol, so dux reads classic keys: {err}"
            ));
        }
        if under_tmux {
            self.start_tmux_probe(mode);
        }
    }

    /// Leave what was typed while dux asked the host about Kitty keys for the
    /// first reader, ahead of anything read after it.
    pub(crate) fn take_kitty_query_input(&mut self, typed: &[u8]) {
        self.terminal_input.give_back(typed);
    }

    /// Read tmux's extended-keys settings on a quiet job and apply them, unless a
    /// newer probe has started by the time the answer lands.
    fn start_tmux_probe(&mut self, mode: dux_core::config::ExtendedKeysMode) {
        let probe = self.host_keys.probes.start();
        self.spawn_quiet_ui_job(crate::host_keys::tmux_keys, move |app, report| {
            app.apply_tmux_report(probe, mode, report);
        });
    }

    /// Apply one tmux probe's answer, ignoring an older probe's answer and one
    /// landing where the host is not a verified tmux.
    pub(crate) fn apply_tmux_report(
        &mut self,
        probe: u64,
        mode: dux_core::config::ExtendedKeysMode,
        report: Option<crate::host_keys::TmuxReport>,
    ) {
        self.apply_tmux_report_to(&mut stdout(), self.host_keys.record, probe, mode, report);
    }

    /// [`Self::apply_tmux_report`] writing to `out` and recording in `record`.
    pub(crate) fn apply_tmux_report_to(
        &mut self,
        out: &mut impl std::io::Write,
        record: &crate::host_keys::HostKeysRecord,
        probe: u64,
        mode: dux_core::config::ExtendedKeysMode,
        report: Option<crate::host_keys::TmuxReport>,
    ) {
        use crate::host_keys;
        if !self.host_keys.probes.is_latest(probe) || self.host_keys.host != host_keys::Host::Tmux {
            return;
        }
        let report = report.unwrap_or_else(|| {
            host_keys::TmuxReport::CommandFailed("the tmux check stopped".to_string())
        });
        let plan = host_keys::plan(mode, host_keys::Host::Tmux, None, Some(&report));
        log_host_keys_plan(&plan);
        if let Err(err) = host_keys::apply_tmux_plan(out, record, &plan) {
            logger::warn(&format!(
                "could not ask tmux for its extended keys, so dux reads classic keys: {err}"
            ));
        }
        self.host_keys.last_tmux_report = Some(report);
        if let Some(warning) = plan.warning {
            self.set_warning(warning);
        }
    }

    /// Decide, for this run, whether dux reads extended keys, for its own key
    /// handling and its bindings alike; both always agree.
    pub(crate) fn set_extended_keys(&mut self, extended_keys: crate::keybindings::ExtendedKeys) {
        self.extended_keys = extended_keys;
        self.bindings.set_extended_keys(extended_keys);
    }

    fn start_run_services(&mut self) {
        self.engine.spawn_changed_files_poller();
        self.engine.spawn_branch_sync_worker();
        self.engine.spawn_project_branch_status_checks();
        self.engine.spawn_gh_status_check();
        // The background server assumes these process-wide workers are running.
        self.start_control_socket();
        self.start_background_server_from_config();
    }

    fn run_loop(&mut self, terminal: &mut crate::screen_backend::ScreenTerminal) -> RunExit {
        loop {
            if self.shutdown_flag.load(Ordering::Relaxed) {
                return RunExit::Quit;
            }

            self.prepare_run_tick();
            self.refresh_run_terminal(terminal);
            // The loop polls at its own cadence, and wakes for a spinner frame;
            // only the DRAW is gated.
            self.draw_and_forward(Instant::now(), |app, now| app.draw_run_frame(terminal, now));

            if let Some(flip) = self.pending_server_flip.take() {
                return RunExit::FlipToServer {
                    listeners: flip.listeners,
                    urls: flip.urls,
                    startup: flip.startup,
                };
            }
            if self.poll_run_input() {
                return RunExit::Quit;
            }
        }
    }

    fn prepare_run_tick(&mut self) {
        self.in_row_pass(Self::run_tick_work);
    }

    fn run_tick_work(&mut self) {
        let _quiet = dux_core::folder_wait::ask_nothing();
        self.drain_events();
        // A `dux config set`, or a hand-run `kill -USR1`, asks for a reload.
        if self.reload_config_on_signal() {
            self.mark_frame_dirty();
        }
        // Browser requests observe this tick's worker results and render now.
        self.service_companion();
        // A browser may have closed the terminal or row a close dialog is for.
        if self.close_dialog_whose_terminal_went() {
            self.mark_frame_dirty();
        }
        // The server log's reader runs on its own thread, so nothing marks the frame.
        self.sync_server_log_viewer();
        self.note_visible_pty_output();
        // Mark the visible tab before signals can change its attention state.
        self.note_focused_agent_viewed();
        self.engine.poll_agent_signals();
        // Re-ask `gh` when the periodic re-check is due, so a rate limit clears.
        self.engine.poll_gh_probe_schedule();
        // Look for the providers' commands again when one changed or the interval passed.
        self.engine.poll_provider_command_schedule();
        // A start waiting on a folder that does not answer goes ahead.
        self.engine.poll_folder_look_waits();
        self.engine.poll_start_folders();
        // An agent whose folder answered after the start comes back as the
        // start would have brought it back.
        let late = self.engine.take_late_reopens();
        self.reopen_at_startup(late);
        self.tick_count = self.tick_count.wrapping_add(1);
        self.reconcile_scroll_mode();
        self.announce_slow_changed_files_read(Instant::now());
        self.announce_slow_diff(Instant::now());
        // The backstop for the modal instruction: its prompt is no longer on screen.
        if matches!(self.prompt, PromptState::None) {
            self.clear_prompt_hint();
        }
        self.reopen_refused_standalone_name();
        self.status.tick(Instant::now(), BUSY_TIMEOUT);
        self.tell_unsaid_notices();
        // The sidebar reflects these per-row flags, and nothing else reports them.
        if self.refresh_row_activity() {
            self.mark_frame_dirty();
        }
        // Who an open dialog names attaches and leaves on other threads.
        if self.refresh_attached_dialog() {
            self.mark_frame_dirty();
        }
    }

    fn refresh_run_terminal(&mut self, terminal: &mut crate::screen_backend::ScreenTerminal) {
        if self.sigwinch_flag.swap(false, Ordering::Relaxed) {
            self.mark_frame_dirty();
            self.note_host_resized();
            if let Err(err) = crate::io_retry::retry_on_interrupt(|| terminal.autoresize()) {
                self.report_runtime_error("terminal resize failed", &err);
            }
        }

        if !self.notes.force_redraw {
            return;
        }
        self.notes.force_redraw = false;
        self.mark_frame_dirty();
        if let Err(err) = crate::screen_backend::clear_screen(terminal) {
            self.report_runtime_error("force redraw failed", &err);
        }
        let _ = execute!(
            stdout(),
            EnableMouseCapture,
            EnableFocusChange,
            EnableBracketedPaste
        );
        // The host terminal does not change, so Kitty keys are re-asserted; tmux's
        // settings may have been reloaded, so they are read again.
        crate::host_keys::reassert_kitty(&mut stdout(), self.host_keys.record);
        if self.host_keys.mode != dux_core::config::ExtendedKeysMode::Off
            && self.host_keys.host == crate::host_keys::Host::Tmux
        {
            self.start_tmux_probe(self.host_keys.mode);
        }
    }

    fn draw_run_frame(
        &mut self,
        terminal: &mut crate::screen_backend::ScreenTerminal,
        now: Instant,
    ) {
        match terminal.draw(|frame| self.render_at(frame, now)) {
            Ok(_) => {
                if self.note_draw_succeeded() {
                    logger::info("terminal draw works again");
                }
            }
            Err(err) => {
                if self.note_draw_failed() {
                    self.report_runtime_error("terminal draw failed", &err);
                }
                // A pause before the next attempt, so a refusing terminal does not
                // spin the loop.
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn focused_host_passthrough_tab(&self) -> Option<String> {
        if !matches!(self.center_mode, CenterMode::Agent) || !self.agent_part_has_focus() {
            return None;
        }
        self.selected_session()
            .map(|session| self.focused_tab_id(&session.id))
    }

    /// Whether the agent's own part is on screen and focused: drawn by the
    /// layout or fullscreen, with the part focus on it.
    pub(crate) fn agent_part_has_focus(&self) -> bool {
        self.selected_terminal_row().is_none()
            && self.focused_part() == CenterPart::Main
            && (self.fullscreen_overlay == FullscreenOverlay::Agent
                || self.layout_parts().contains(&CenterPart::Main))
    }

    fn forward_host_passthrough(&mut self) {
        let focused_tab = self.focused_host_passthrough_tab();
        let under_tmux = self.engine.host_under_tmux();
        let mut bytes = std::mem::take(&mut self.host_forward_carry);
        bytes.extend_from_slice(&self.engine.take_host_passthrough(
            focused_tab.as_deref(),
            if under_tmux {
                dux_core::engine::PassthroughWrap::Tmux
            } else {
                dux_core::engine::PassthroughWrap::Plain
            },
        ));
        if bytes.is_empty() {
            return;
        }
        if bytes.len() > HOST_FORWARD_MAX_PER_TICK {
            // The carry bounds each write without splitting the byte stream.
            self.host_forward_carry = bytes.split_off(HOST_FORWARD_MAX_PER_TICK);
        }

        let mut out = stdout();
        let Err(err) = out.write_all(&bytes).and_then(|()| out.flush()) else {
            return;
        };
        let now = Instant::now();
        let should_log = self
            .host_forward_error_logged_at
            .is_none_or(|at| at.elapsed() >= HOST_FORWARD_ERROR_LOG_INTERVAL);
        if should_log {
            self.host_forward_error_logged_at = Some(now);
            logger::warn(&format!(
                "failed to forward agent passthrough sequences to the host terminal: {err}"
            ));
        }
    }

    /// Which reader takes this iteration's input: the debugger, else the
    /// forwarding path when typing into a program, else the windowed interface.
    fn run_input_reader(&self) -> RunInputReader {
        if self.input_debugger_open() {
            RunInputReader::Debugger
        } else if self.should_poll_raw_input() {
            RunInputReader::Forwarding
        } else {
            RunInputReader::Structured
        }
    }

    fn poll_run_input(&mut self) -> bool {
        self.poll_run_input_from(crate::terminal_input::terminal())
    }

    /// One iteration's input, read from `terminal`: the run loop's or a test's.
    pub(crate) fn poll_run_input_from(&mut self, terminal: BorrowedFd<'_>) -> bool {
        let reader = self.run_input_reader();
        self.end_what_other_readers_hold(reader);
        let should_exit = match reader {
            RunInputReader::Debugger => match self.poll_debug_raw_input(terminal) {
                Ok(should_exit) => should_exit,
                Err(err) => {
                    self.report_runtime_error(
                        "the input debugger could not read the terminal's input",
                        err.as_ref(),
                    );
                    false
                }
            },
            RunInputReader::Forwarding => self.poll_raw_run_input(terminal),
            RunInputReader::Structured => self.poll_structured_run_input(terminal),
        };
        self.keys_went_to = Some(self.key_destination());
        should_exit
    }

    /// End what a reader other than `reader` still holds: a key's start is dropped,
    /// and a paste's rest is dropped as it arrives.
    fn end_what_other_readers_hold(&mut self, reader: RunInputReader) {
        let forwarding_to = if reader == RunInputReader::Forwarding {
            self.selected_terminal_surface_id()
        } else {
            None
        };
        if reader == self.last_input_reader && forwarding_to == self.forwarding_reader_pty {
            // Between polls no key is read, so a key move there is one no key made.
            if reader == RunInputReader::Structured
                && self
                    .keys_went_to
                    .as_ref()
                    .is_some_and(|went| *went != self.key_destination())
            {
                self.end_windowed_reader_held();
            }
            return;
        }
        if self
            .paste_remainder
            .as_ref()
            .is_some_and(|cut| cut.hand_over_seen)
        {
            self.paste_remainder = None;
        }
        if reader != RunInputReader::Debugger {
            self.end_debug_raw_input_cut_off();
        }
        if reader != RunInputReader::Structured {
            self.end_windowed_reader_held();
        }
        if forwarding_to != self.forwarding_reader_pty {
            self.end_forwarding_raw_input();
        }
        self.forwarding_reader_pty = forwarding_to;
        self.last_input_reader = reader;
        if let Some(cut) = &mut self.paste_remainder {
            cut.hand_over_seen = true;
        }
    }

    /// Drop the start of a key or a paste the windowed interface holds.
    fn end_windowed_reader_held(&mut self) {
        let begun = self.terminal_input.end_begun_sequence();
        match begun.strip_prefix(crate::raw_input::BRACKET_PASTE_START) {
            Some(pasted) => self.cut_paste_off(pasted),
            None => self.cut_key_start_off(&begun),
        }
    }

    /// Drop the rest of a paste a reader stopped reading, `held` being the bytes
    /// it held, from what the terminal sends next.
    pub(crate) fn cut_paste_off(&mut self, held: &[u8]) {
        self.paste_remainder = Some(CutPaste {
            rest: crate::raw_input::PasteRemainder::after(held, paste_clock()),
            hand_over_seen: false,
        });
    }

    /// The same for `begun`, the start of a key a reader stopped reading, when it
    /// may be a paste whose start marker was cut in two; anything else is dropped.
    pub(crate) fn cut_key_start_off(&mut self, begun: &[u8]) {
        if crate::raw_input::is_cut_paste_start(begun) {
            self.paste_remainder = Some(CutPaste {
                rest: crate::raw_input::PasteRemainder::after_start_of_marker(begun, paste_clock()),
                hand_over_seen: false,
            });
        }
    }

    /// Wait up to `timeout` for `terminal` to have bytes; a resize ends the wait,
    /// and an ended or unwatchable terminal answers no.
    pub(crate) fn wait_for_terminal(
        &mut self,
        terminal: BorrowedFd<'_>,
        timeout: Duration,
    ) -> rustix::io::Result<bool> {
        let reading = self.terminal_reading;
        if reading == TerminalReading::Failed && timeout.is_zero() {
            return Ok(false);
        }
        let resting = reading != TerminalReading::Reading;
        let wake = self.resize_wake.as_ref().map(AsFd::as_fd);
        let waited = match (resting, wake) {
            (false, _) => raw_forward::wait_for_input_or_wake(terminal, wake, timeout)?,
            (true, Some(wake)) => raw_forward::Waited {
                woken: raw_forward::wait_for_input_or_wake(wake, None, timeout)?.input,
                ..raw_forward::Waited::default()
            },
            (true, None) => {
                thread::sleep(timeout);
                raw_forward::Waited::default()
            }
        };
        if waited.woken
            && let Some(wake) = &self.resize_wake
        {
            wake.clear();
            self.sigwinch_flag.store(true, Ordering::Relaxed);
        }
        let looked = if reading == TerminalReading::Failed {
            self.terminal_reading = TerminalReading::Reading;
            raw_forward::wait_for_input_or_wake(terminal, None, Duration::ZERO)?
        } else {
            waited
        };
        if looked.unwatchable {
            self.terminal_reading = TerminalReading::Ended;
            logger::warn(
                "the terminal cannot be waited on, so dux reads no more keys; it quits on the \
                 terminal's hang-up signal",
            );
            return Ok(false);
        }
        Ok(looked.input)
    }

    /// One read of `terminal` into `buf`, less the rest of a paste a hand-over cut
    /// off; returns how many bytes it leaves at the start of `buf`.
    pub(crate) fn read_terminal(
        &mut self,
        terminal: BorrowedFd<'_>,
        buf: &mut [u8],
    ) -> rustix::io::Result<usize> {
        let n = self.read_terminal_whole(terminal, buf)?;
        Ok(self.drop_paste_remainder(&mut buf[..n]))
    }

    /// Drop the rest of a cut-off paste from the start of `read`, moving what
    /// follows to the front; returns how many bytes are left.
    fn drop_paste_remainder(&mut self, read: &mut [u8]) -> usize {
        let end = self.paste_remainder_in(read);
        read.copy_within(end.., 0);
        read.len() - end
    }

    /// How many leading bytes of `read` belong to the rest of a cut-off paste.
    pub(crate) fn paste_remainder_in(&mut self, read: &[u8]) -> usize {
        if read.is_empty() {
            return 0;
        }
        let Some(cut) = self.paste_remainder.as_mut() else {
            return 0;
        };
        let Some(end) = cut.rest.end_in_read(read, paste_clock()) else {
            return read.len();
        };
        self.paste_remainder = None;
        end
    }

    /// One read of `terminal` into `buf`, as much as it has ready; a read of
    /// nothing or a gone-terminal error means its input has ended.
    fn read_terminal_whole(
        &mut self,
        terminal: BorrowedFd<'_>,
        buf: &mut [u8],
    ) -> rustix::io::Result<usize> {
        let (n, gone) = match raw_forward::read_raw_chunk(terminal, buf) {
            Ok(n) => (n, None),
            Err(err) if raw_forward::terminal_is_gone(err) => (0, Some(err)),
            Err(err) => {
                self.terminal_reading = TerminalReading::Failed;
                return Err(err);
            }
        };
        if n == 0 && !buf.is_empty() && self.terminal_reading != TerminalReading::Ended {
            self.terminal_reading = TerminalReading::Ended;
            let how = gone.map_or_else(|| "has ended".to_string(), |err| format!("failed: {err}"));
            logger::warn(&format!(
                "the terminal's input {how}, so dux reads no more keys; it quits on the \
                 terminal's hang-up signal"
            ));
        }
        Ok(n)
    }

    fn poll_raw_run_input(&mut self, terminal: BorrowedFd<'_>) -> bool {
        match self.poll_and_forward_raw_input(terminal) {
            Ok(should_exit) => should_exit,
            Err(err) => {
                self.report_runtime_error(
                    "interactive input failed; staying in the current session",
                    err.as_ref(),
                );
                false
            }
        }
    }

    fn poll_structured_run_input(&mut self, terminal: BorrowedFd<'_>) -> bool {
        if !self.terminal_input.has_unread() {
            let idle_poll_ms = if self.any_row_animating() { 33 } else { 100 };
            let poll_ms = idle_poll_ms.min(self.max_poll_ms());
            let wait = self.input_wait(Instant::now(), Duration::from_millis(poll_ms));
            match self.read_terminal_into_input(terminal, wait) {
                Ok(true) => {}
                Ok(false) => return false,
                Err(err) => {
                    self.report_runtime_error(
                        "event polling failed; input handling was skipped",
                        &err,
                    );
                    return false;
                }
            }
        }
        self.drain_terminal_input(terminal)
    }

    /// Wait up to `timeout` for `terminal` and add one read to `terminal_input`;
    /// returns whether anything was read.
    fn read_terminal_into_input(
        &mut self,
        terminal: BorrowedFd<'_>,
        timeout: Duration,
    ) -> std::io::Result<bool> {
        if !self.wait_for_terminal(terminal, timeout)? {
            return Ok(false);
        }
        let mut buf = [0u8; crate::terminal_input::READ_SIZE];
        let n = self.read_terminal_whole(terminal, &mut buf)?;
        let kept = self.drop_paste_remainder(&mut buf[..n]);
        self.terminal_input.push_end_of_read(&buf[..kept], n);
        Ok(n > 0)
    }

    /// Handle events while this reader still takes input. An event that hands
    /// input to another reader leaves every byte after it in `terminal_input`.
    fn drain_terminal_input(&mut self, terminal: BorrowedFd<'_>) -> bool {
        loop {
            let Some(event) = self.terminal_input.next_event() else {
                match self.read_terminal_into_input(terminal, Duration::ZERO) {
                    Ok(true) => continue,
                    Ok(false) => return false,
                    Err(err) => {
                        self.report_runtime_error(
                            "event read failed; input handling was skipped",
                            &err,
                        );
                        return false;
                    }
                }
            };
            if self.handle_terminal_event(event) {
                return true;
            }
            if self.run_input_reader() != RunInputReader::Structured {
                return false;
            }
        }
    }

    /// SIGTERM every running agent and terminal PTY and wait up to `shutdown_timeout_seconds`,
    /// after the terminal is restored; a second SIGINT/SIGTERM cuts the wait short.
    fn shutdown_agents_gracefully(&mut self) {
        let grace = dux_core::config::shutdown_grace(self.engine.config.shutdown_timeout_seconds);
        wind_down_for_quit(&mut self.engine, grace, &self.shutdown_flag, |line| {
            crate::line_to_stderr(format_args!("{line}"));
        });
    }

    fn should_poll_raw_input(&self) -> bool {
        matches!(self.prompt, PromptState::None)
            && self.server_log_viewer.is_none()
            && !matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog)
            && matches!(
                self.input_target,
                InputTarget::Agent | InputTarget::Terminal
            )
    }

    fn restore_sessions(&mut self) {
        let _quiet = dux_core::folder_wait::ask_nothing();
        logger::info(&format!(
            "restoring {} persisted sessions",
            self.engine.sessions.len()
        ));
        // The Detached/Exited-by-worktree-existence rule is core-owned
        // (`Engine::normalize_restored_sessions`, shared with the web bootstrap); this adds reopen.
        self.engine.normalize_restored_sessions();
        self.auto_reopen_eligible_sessions();
    }

    /// Dispatch the startup auto-reopen launches one at a time; the eligibility rule is
    /// core-owned (`Engine::auto_reopen_candidates`, shared with the web server's startup pass).
    fn auto_reopen_eligible_sessions(&mut self) {
        let tabs = self.engine.auto_reopen_candidates();
        self.reopen_at_startup(tabs);
    }

    /// Dispatch the startup reopen of `tabs`, each as the start dispatches its own.
    fn reopen_at_startup(&mut self, tabs: Vec<dux_core::engine::AutoReopenTab>) {
        for tab in tabs {
            if let Some(request) = self
                .engine
                .auto_reopen_launch_request(&tab, self.pty_size_for_launch())
            {
                self.dispatch_agent_launch(request);
            }
        }
    }

    /// Populate the in-memory PR status map from the database so the UI shows
    /// PR state immediately on startup, before the first background poll.
    fn seed_pull_requests_from_db(&mut self) {
        // The seed, including the shared "OPEN"/"MERGED"/"CLOSED" decode, is the core-owned
        // `Engine::seed_pull_requests_from_store`, shared with the web bootstrap.
        self.engine.seed_pull_requests_from_store();
    }

    /// Close the help overlay if it is open, reporting whether it was. It is not a
    /// [`PromptState`] variant, so this is its one close path, and it always reopens at the top.
    pub(crate) fn close_help_overlay(&mut self) -> bool {
        if self.help_scroll.is_none() {
            return false;
        }
        self.help_scroll = None;
        true
    }

    pub(crate) fn close_top_overlay(&mut self) -> bool {
        // Whatever layer this closes, an instruction describing an open modal is
        // no longer describing anything on screen.
        self.clear_prompt_hint();
        // The agent-list filter is the top-most dismissible layer on the Left pane; Esc clears the
        // query and restores the full list without activating a row.
        if self.agent_filter.is_some() {
            self.close_agent_filter();
            self.set_info("Cleared the agent filter. Showing every agent again.");
            return true;
        }
        if matches!(self.fullscreen_overlay, FullscreenOverlay::Terminal) {
            // Snap to the live edge while the surface still resolves the terminal client; an offset
            // left behind would bring the pane back parked in history while the child prints below it.
            self.reset_pty_scrollback();
            // Back to the center pane with focus kept on the terminal, the way
            // leaving the agent's fullscreen keeps it on the agent.
            self.fullscreen_overlay = FullscreenOverlay::None;
            self.input_target = InputTarget::None;
            let key = self.bindings.label_for(Action::ToggleFullscreen);
            self.set_info(format!(
                "Closed fullscreen terminal. Press {key} to reopen."
            ));
            return true;
        }
        if matches!(self.fullscreen_overlay, FullscreenOverlay::StartupLog) {
            self.fullscreen_overlay = FullscreenOverlay::None;
            // A promoted viewer carries a return ticket to the picker it came from, so leaving it
            // hands the run list back as it was left; with no ticket it closes outright.
            let returned = self
                .startup_log_viewer
                .take()
                .and_then(|viewer| viewer.return_to);
            self.terminal_selection = None;
            self.startup_log_selection = None;
            if let Some(prompt) = returned {
                self.prompt = PromptState::StartupCommandLogs(*prompt);
                self.set_info("Closed the startup command log. Back in the run list.");
            }
            // The outright close says nothing; returning to the run list does, because that lands
            // somewhere the viewer did not come from.
            return true;
        }
        // The NON-interactive agent fullscreen dismisses like any other overlay; interactive mode
        // never reaches here, since its keys go through the raw-input passthrough.
        if matches!(self.fullscreen_overlay, FullscreenOverlay::Agent) {
            // Same live-edge snap as `exit_interactive_mode`: the minimized pane must never come
            // back parked in history, showing content the child has already printed past.
            self.reset_pty_scrollback();
            self.fullscreen_overlay = FullscreenOverlay::None;
            self.input_target = InputTarget::None;
            let key = self.bindings.label_for(Action::ToggleFullscreen);
            // Say what the minimized pane does now: a live surface is typeable (the reset above is
            // what makes it so), while a dormant tab's relaunch screen has nothing to type into.
            if self.center_typeable() {
                self.set_info(format!(
                    "Minimized the agent pane. Typing still reaches the agent; press {key} for fullscreen."
                ));
            } else {
                self.set_info(format!(
                    "Minimized the agent pane. Press {key} to go fullscreen again."
                ));
            }
            return true;
        }
        // The first-load screens dismiss like any other prompt, except that dismissal also records
        // the running version as seen, so they cannot take the generic path that blanks `prompt`.
        if matches!(self.prompt, PromptState::FirstLoad(_)) {
            self.dismiss_first_load_prompt();
            let palette_key = self.bindings.label_for(Action::OpenPalette);
            self.set_info(format!(
                "Dismissed. Press {palette_key} and run show-welcome-screen or show-release-notes \
                 to see these again."
            ));
            return true;
        }
        if !matches!(self.prompt, PromptState::None) {
            // No confirmation: a dialog leaving the screen is a big and
            // unmistakable change.
            self.prompt = PromptState::None;
            return true;
        }
        if self.close_help_overlay() {
            return true;
        }
        if matches!(self.center_mode, CenterMode::Diff { .. }) {
            // No confirmation: the whole centre pane changes back to the
            // agent's output.
            self.center_mode = CenterMode::Agent;
            self.focus = FocusPane::Files;
            self.abandon_pending_diff();
            return true;
        }
        false
    }

    /// Closes the diff overlay if one is open, leaving focus, input target and the status line
    /// untouched; the middle pane falls back to the newly-selected agent's terminal.
    pub(crate) fn close_diff_view(&mut self) {
        if matches!(self.center_mode, CenterMode::Diff { .. }) {
            self.center_mode = CenterMode::Agent;
            self.abandon_pending_diff();
        }
    }

    /// The moment the screen in hand belongs to: the one the redraw gate decided
    /// with while a render runs, the current time for anything else.
    pub(crate) fn frame_moment(&self) -> Instant {
        self.redraw.frame_moment.unwrap_or_else(Instant::now)
    }

    /// Time from the animation reference to [`Self::frame_moment`].
    pub(crate) fn animation_elapsed(&self) -> Duration {
        self.frame_moment()
            .saturating_duration_since(self.start_time)
    }

    /// Returns the spinner frame index at [`Self::frame_moment`], by wall-clock time
    /// (`SPINNER_FRAME_MS` per frame), constant-speed regardless of event-loop frequency.
    pub(crate) fn spinner_frame_index(&self) -> usize {
        u128_to_usize_wrapping(
            self.animation_elapsed().as_millis() / crate::theme::SPINNER_FRAME_MS,
        ) % crate::theme::SPINNER_FRAMES.len()
    }

    /// Whether the sidebar attention glyph is visible at this point of its blink cycle at
    /// [`Self::frame_moment`]; wall-clock based, like the spinner, so the cadence stays
    /// constant regardless of event-loop frequency.
    pub(crate) fn attention_blink_on(&self) -> bool {
        attention_blink_phase(self.animation_elapsed().as_millis())
    }

    /// Whether anything on screen has a live animation (a working agent or terminal, an attention
    /// blink, or the modal refusal cue), so the run loop polls fast; the cue ends on its own.
    pub(crate) fn any_row_animating(&self) -> bool {
        if self.refusal_blink_running() {
            return true;
        }
        let attention_on = self.engine.config.ui.attention_indicator;
        let agents = self.engine.sessions.iter().any(|s| {
            let status = self.engine.session_status(&s.id);
            matches!(s.status, crate::model::SessionStatus::Active)
                && (status.working
                    || (attention_on && (status.needs_you || status.turn_failed_unseen())))
        });
        // `terminal_is_working`, not `is_agent_streaming`: a terminal running a quiet foreground
        // app is "Running" even with no output streaming.
        let terminals = self
            .engine
            .companion_terminals
            .keys()
            .any(|id| self.engine.terminal_is_working(id));
        agents || terminals
    }

    /// The key `handle_key` sees for a crossterm key, or `None` when it is dropped; the input
    /// debugger gets the raw key, everywhere else gets [`crate::key_encode::acted_on_key`].
    fn structured_key(
        &self,
        key: crossterm::event::KeyEvent,
    ) -> Option<crossterm::event::KeyEvent> {
        if matches!(self.prompt, PromptState::DebugInput { .. }) {
            return Some(key);
        }
        crate::key_encode::acted_on_key(key, self.extended_keys)
    }

    /// Route one crossterm event to its handler, returning whether the app should exit. Every
    /// event, keys and mouse presses included, is reachable from a test here.
    pub(crate) fn handle_terminal_event(&mut self, event: Event) -> bool {
        // Every input event is a redraw source; none of the handlers below has
        // to remember it.
        self.mark_frame_dirty();
        match event {
            Event::Key(key) => match self.structured_key(key).map(|key| self.handle_key(key)) {
                None => false,
                Some(Ok(exit)) => exit,
                Some(Err(err)) => {
                    self.report_runtime_error("key handling failed", err.as_ref());
                    false
                }
            },
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Resize(_, _) => {
                self.note_host_resized();
                false
            }
            Event::FocusGained => {
                self.terminal_focus.on_focus_gained(Instant::now());
                false
            }
            Event::FocusLost => {
                // The release will land on whatever window took the focus,
                // never here.
                self.retire_pending_link_click();
                self.row_drag = None;
                self.tab_drag = None;
                self.end_terminal_selection_drag();
                self.terminal_focus.on_focus_lost();
                false
            }
            Event::Paste(_) if self.server_log_viewer.is_some() => false,
            Event::Paste(text) => {
                self.handle_paste(&text);
                false
            }
        }
    }

    /// Retire the gestures a resize of the host window invalidates.
    fn note_host_resized(&mut self) {
        // The grid the press was aimed at has reflowed, and so has the cell
        // that carried its link.
        self.retire_pending_link_click();
        // The sidebar reflowed too, so the drag is retired rather than dropped somewhere the user
        // did not choose.
        self.row_drag = None;
        self.tab_drag = None;
    }

    pub(crate) fn set_info(&mut self, message: impl Into<dux_core::status_text::StatusText>) {
        self.set_status_text(StatusTone::Info, message.into());
    }

    /// Put a UI hint on the status line, keyed under one key so a newer hint replaces the older in
    /// place rather than queueing behind it.
    pub(crate) fn set_ui_hint(&mut self, message: impl Into<dux_core::status_text::StatusText>) {
        self.status.set(
            Instant::now(),
            Some(UI_HINT_KEY.to_string()),
            StatusTone::Info,
            message,
        );
    }

    /// Clear the message the user was looking at when they opened the palette, and the palette's
    /// own hint with it; anything that arrived since stays, because nobody has read it yet.
    pub(crate) fn clear_status_line(&mut self) {
        let target = match std::mem::take(&mut self.palette_opened_over) {
            PaletteOpenedOver::Status(shown) => Some(shown),
            PaletteOpenedOver::EmptyLine => None,
            PaletteOpenedOver::NotRecorded => self.status.showing(),
        };
        if let Some(generation) = self.palette_hint_gen.take() {
            self.status.clear(UI_HINT_KEY, Some(generation));
        }
        match target {
            // Gone already, or replaced in place by the palette's hint, which
            // has just been retired: either way that was the clear.
            Some(shown) => {
                self.status.clear_shown(&shown, Instant::now());
            }
            None => self.set_info("The status line is already clear."),
        }
    }

    /// The same slot, for a hint that has to warn: the toggle worked but left
    /// the user somewhere they need to know about.
    pub(crate) fn set_ui_hint_warning(
        &mut self,
        message: impl Into<dux_core::status_text::StatusText>,
    ) {
        self.status.set(
            Instant::now(),
            Some(UI_HINT_KEY.to_string()),
            StatusTone::Warning,
            message,
        );
    }

    /// Put the open modal's instruction on the status line, keyed like a chrome hint and cleared
    /// rather than left to expire once the prompt is gone.
    pub(crate) fn set_prompt_hint(
        &mut self,
        message: impl Into<dux_core::status_text::StatusText>,
    ) {
        self.status.set_scoped(
            Instant::now(),
            Some(PROMPT_HINT_KEY.to_string()),
            StatusTone::Info,
            message,
            dux_core::statusline::StatusScope::All,
            dux_core::statusline::Stickiness::Dismisses,
        );
    }

    /// Retire the open modal's instruction; every close, confirm and cancel calls this, and the
    /// run loop's maintenance pass is the backstop for any close path that forgets.
    pub(crate) fn clear_prompt_hint(&mut self) {
        self.status.clear(PROMPT_HINT_KEY, None);
    }

    /// Open one address in the user's browser, off the interface thread. The launcher is another
    /// process and may take a moment, so this is a keyed busy the worker's outcome replaces.
    pub(crate) fn open_url_in_browser(
        &mut self,
        url: impl Into<String>,
        success: impl Into<dux_core::status_text::StatusText>,
    ) {
        let url = url.into();
        let success = success.into();
        let opener = Arc::clone(&self.url_opener);
        let failed_url = url.clone();
        let op = dux_core::engine::status_op(dux_core::status_text![
            "Opening ",
            n(&url),
            " in your default browser..."
        ])
        .on_success(move |(): &()| dux_core::engine::Final::info(success))
        .on_failure(move |error: &String| {
            dux_core::engine::Final::error(dux_core::status_text![
                "Could not open ",
                n(&failed_url),
                " in your default browser: ",
                format!("{error}. Copy the address and open it by hand.")
            ])
        });
        let reaction = self
            .engine
            .spawn_status_op(op, move || opener(&url).map_err(|err| format!("{err:#}")));
        self.apply_reaction(reaction);
    }

    /// Set an anonymous (unkeyed) `Busy` status; production busy states ride a keyed status op,
    /// so this remains only as a test helper that simulates an unrelated busy on screen.
    #[cfg(test)]
    pub(crate) fn set_busy(&mut self, message: impl Into<dux_core::status_text::StatusText>) {
        self.status
            .set(Instant::now(), None, StatusTone::Busy, message);
    }

    pub(crate) fn set_warning(&mut self, message: impl Into<dux_core::status_text::StatusText>) {
        self.status
            .set(Instant::now(), None, StatusTone::Warning, message);
    }

    /// Set a warning that outlives the warning window while its condition stays true. Returns the
    /// generation it wrote, so the producer can retire its own message later.
    pub(crate) fn set_pinned_warning(
        &mut self,
        message: impl Into<dux_core::status_text::StatusText>,
    ) -> dux_core::statusline::Generation {
        let generation = self
            .status
            .set(Instant::now(), None, StatusTone::Warning, message);
        self.status.pin();
        generation
    }

    /// Put `text` on the status line in `tone`, keeping any prose segments it
    /// carries so the status bar renders every name as a chip.
    pub(crate) fn set_status_text(
        &mut self,
        tone: StatusTone,
        text: dux_core::status_text::StatusText,
    ) {
        self.status.set_scoped(
            Instant::now(),
            None,
            tone,
            text,
            dux_core::statusline::StatusScope::All,
            dux_core::statusline::Stickiness::Dismisses,
        );
    }

    pub(crate) fn set_error(&mut self, message: impl Into<dux_core::status_text::StatusText>) {
        self.set_status_text(StatusTone::Error, message.into());
    }

    /// Structured refusal sentence for an engine error, or `None` for a plain
    /// error so callers can add their own prefix before showing it.
    pub(crate) fn engine_refusal_status(
        &self,
        error: &anyhow::Error,
    ) -> Option<dux_core::status_text::StatusText> {
        #[cfg(test)]
        ENGINE_REFUSAL_STATUS_CALLS.set(ENGINE_REFUSAL_STATUS_CALLS.get() + 1);
        if let Some(in_the_way) = error.downcast_ref::<dux_core::operations::InTheWay>() {
            Some(self.engine.terminal_refusal(in_the_way))
        } else if let Some(refusal) = error.downcast_ref::<dux_core::git::Refusal>() {
            Some(refusal.as_prose().clone().into())
        } else if let Some(classify) = error.downcast_ref::<dux_core::git::DiscardClassifyError>() {
            Some(classify.as_prose().clone().into())
        } else {
            dux_core::answer::reason_of(error)
                .segments
                .map(|segments| dux_core::prose::Prose::from_segments(segments).into())
        }
    }

    /// Put an engine refusal on the status line; an in-the-way config write is
    /// named by what it is saving, not by a record id the terminal UI cannot look up.
    pub(crate) fn set_engine_error(&mut self, error: &anyhow::Error) {
        self.set_engine_error_or(error, |err| format!("{err:#}").into());
    }

    /// Like [`Self::set_engine_error`], letting the caller format a plain error
    /// that is not a structured engine refusal (for example adding a prefix).
    pub(crate) fn set_engine_error_or(
        &mut self,
        error: &anyhow::Error,
        fallback: impl FnOnce(&anyhow::Error) -> dux_core::status_text::StatusText,
    ) {
        let message = self
            .engine_refusal_status(error)
            .unwrap_or_else(|| fallback(error));
        self.set_error(message);
    }

    /// Show `error` when it is a refusal a person can act on; whether it was.
    pub(crate) fn show_engine_refusal(&mut self, error: &anyhow::Error) -> bool {
        if dux_core::answer::reason_of(error).reason == dux_core::answer::Reason::InTheWay {
            self.set_engine_error(error);
            true
        } else {
            false
        }
    }

    /// Show a status-line warning when a missing project is highlighted, or
    /// clear the warning when the selection moves away from one.
    pub(crate) fn update_missing_project_warning(&mut self) {
        let missing_path = self
            .left_items()
            .get(self.selected_left)
            .copied()
            .and_then(|item| match item {
                // No project rows in the flat list; warn when the selected agent's
                // own project has a missing path.
                LeftItem::Session(idx) => {
                    let s = self.engine.sessions.get(idx)?;
                    // A standalone agent has no project, so no project-path
                    // warning can apply to it.
                    let project_id = s.project_id()?;
                    let p = self.engine.projects.iter().find(|p| p.id == project_id)?;
                    p.path_missing.then(|| p.path.clone())
                }
                LeftItem::Terminal(_) | LeftItem::InactiveToggle => None,
            });
        if let Some(path) = missing_path {
            self.missing_project_warning_gen =
                Some(self.set_pinned_warning(dux_core::status_text![
                    "Project path not found: ",
                    n(&path)
                ]));
            return;
        }
        // Clear only the warning this helper wrote: a tone check would also match the pinned
        // restart and theme warnings, and take another producer's standing warning with it.
        if let Some(generation) = self.missing_project_warning_gen.take() {
            self.status.clear_anonymous_generation(generation);
        }
    }

    /// Whether the minimized center pane types into the focused surface's PTY: Center focused,
    /// nothing modal or fullscreen, the agent surface showing and live. Scroll state is separate.
    pub(crate) fn center_typeable(&self) -> bool {
        self.focus == FocusPane::Center
            && matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            && self.input_target == InputTarget::None
            && matches!(self.prompt, PromptState::None)
            && self.help_scroll.is_none()
            && self.macro_bar.is_none()
            && !self.resize_mode
            && matches!(self.center_mode, CenterMode::Agent)
            && self.selected_terminal_surface_client().is_some()
    }

    fn report_runtime_error(&mut self, context: &str, err: &dyn std::error::Error) {
        logger::error(&format!("{context}: {err}"));
        self.set_error(format!("{context}: {err}"));
    }

    pub(crate) fn open_resource_monitor(&mut self) {
        self.prompt = PromptState::ResourceMonitor {
            rows: Vec::new(),
            scroll_offset: 0,
            selected_row: 0,
            expanded: HashSet::new(),
            last_refresh: Instant::now(),
            cpu_window: CpuWindow::Short,
        };
        self.engine.spawn_resource_stats_worker();
    }

    /// True for actions that require a git repository and are absent (never
    /// shown in hints, help, or the command palette) while a plain-folder
    /// standalone agent is selected. An action that needs a branch rather than
    /// a repository is absent for every standalone agent, and lives in
    /// [`Self::is_standalone_absent_action`].
    pub(crate) fn is_git_only_action(action: Action) -> bool {
        matches!(
            action,
            Action::StageUnstage
                | Action::CommitChanges
                | Action::EngageCommitInput
                | Action::ExitCommitInput
                | Action::PushToRemote
                | Action::PullFromRemote
        )
    }

    /// True for actions that require a managed worktree and are absent (never
    /// shown in hints, help, or the command palette) while a standalone agent is
    /// selected, whether its folder is a repository or not.
    pub(crate) fn is_standalone_absent_action(action: Action) -> bool {
        matches!(
            action,
            Action::ForkAgent
                | Action::RerunStartupCommandOnAgent
                | Action::RecreateWorkingCopy
                | Action::ManageWorktrees
        )
    }

    fn is_palette_action_available(&self, action: Action) -> bool {
        if self.selected_session_is_plain_folder() && Self::is_git_only_action(action) {
            return false;
        }
        if self.selected_session_is_standalone() && Self::is_standalone_absent_action(action) {
            return false;
        }
        match action {
            Action::OpenCurrentPullRequest => self.current_pr_info().is_some(),
            // Not gated on `gh`: an unusable `gh` keeps the agent's pull requests, so the
            // command stays and the engine refuses with a sentence that says how to fix it.
            // Turning the integration off clears them, which hides the command.
            Action::RefreshPullRequests => self
                .selected_session()
                .is_some_and(|s| self.engine.pull_request_refresh_offered(&s.id)),
            // Gated on the integration being on, not on the current status: the re-check is the way
            // back from an unusable `gh`, and with the integration off nothing shows to hide.
            Action::RecheckGithub | Action::ToggleHideFinishedPrs => {
                self.engine.github_integration_enabled
            }
            // The PR flows require GitHub integration plus an authenticated gh.
            Action::NewAgentFromPr => self.github_pr_agent_command_available(),
            // Offered for any agent while the integration is on and no attach is
            // resolving; not gated on `gh`, since hide, detach and ordering touch no network.
            Action::PullRequests => {
                self.engine.github_integration_enabled
                    && !self.pr_attach_pending_on_selection()
                    && self.selected_session().is_some()
            }
            // A standalone agent has no branch features at all, so its fork command is
            // absent rather than disabled, whether or not its folder is a repository.
            // With no agent selected there is no folder to lack them, and the row stays
            // as it was.
            Action::ForkAgent => self
                .selected_session()
                .is_none_or(dux_core::model::AgentSession::supports_branch_git),
            // Offered only in the one state it exists for, and hidden rather than disabled: the
            // repair would otherwise sit in the palette promising nothing needs it.
            Action::RecreateWorkingCopy => self
                .selected_session()
                .is_some_and(|s| self.engine.recreate_working_copy_inputs(&s.id).is_some()),
            // The terminal-move commands are offered only while a terminal exists; the agent-move
            // commands are always offered and guard at invoke.
            Action::MoveTerminalUp
            | Action::MoveTerminalDown
            | Action::MoveTerminalTop
            | Action::MoveTerminalBottom => !self.engine.companion_terminals.is_empty(),
            _ => true,
        }
    }

    /// True while a manual pull-request attach is still resolving for the selected agent; the
    /// engine refuses attach, detach and resume until it lands, and the background check blocks nothing.
    fn pr_attach_pending_on_selection(&self) -> bool {
        self.selected_session().is_some_and(|s| {
            self.engine
                .is_in_flight(&dux_core::engine::InFlightKey::PrAttach(s.id.clone()))
        })
    }

    pub(crate) fn github_pr_agent_command_available(&self) -> bool {
        self.engine.pr_agent_command_available()
    }

    /// Rebuilds `config.projects` from the live project list without writing to disk; callers
    /// then route the save through `engine.config_writer.save_eager` so it joins the queue.
    pub(crate) fn update_config_projects_from_runtime(&mut self) {
        let existing_projects = self.engine.config.projects.clone();
        let mut projects = self
            .engine
            .projects
            .iter()
            .map(|project| runtime_project_to_config(project, &existing_projects))
            .collect();
        self.engine.keep_late_project_changes_out(&mut projects);
        self.engine.config.projects = projects;
    }

    /// `config.projects` rebuilt from the runtime projects, stripping `leading_branch` for
    /// portability, for the caller to save through the writer's queue.
    pub(crate) fn rebuilt_config_projects(&self) -> Vec<crate::config::ProjectConfig> {
        let existing_projects = &self.engine.config.projects;
        let mut config_project_configs = self
            .engine
            .projects
            .iter()
            .map(|project| {
                let mut config = runtime_project_to_config(project, existing_projects);
                config.leading_branch = None;
                config
            })
            .collect::<Vec<_>>();
        self.engine
            .keep_late_project_changes_out(&mut config_project_configs);
        config_project_configs
    }

    /// The palette's matches, phrase hits first and the looser ones after, with everything the
    /// current state cannot run removed, as one flat list in the order the palette draws.
    pub(crate) fn filtered_palette_commands(
        &self,
        input: &str,
    ) -> Vec<&crate::keybindings::RuntimeBinding> {
        self.bindings
            .filtered_palette(input)
            .into_iter()
            .filter(|binding| self.is_palette_action_available(binding.action))
            .collect()
    }

    pub(crate) fn execute_command(&mut self, command: &str) -> Result<()> {
        self.in_input_pass(Ok(()), |app| app.run_command(command))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per palette command, each handing the command to the method that carries it out"
    )]
    fn run_command(&mut self, command: &str) -> Result<()> {
        let command = command.trim();
        let action = dux_core::palette::PALETTE_COMMANDS
            .iter()
            .find(|palette| palette.name == command)
            .map(|palette| palette.action);
        if action.is_some_and(row_card::changes_agent_row) && self.refuse_row_change() {
            return Ok(());
        }
        match command {
            "new-agent" => {
                self.create_agent_for_selected_project();
                Ok(())
            }
            "new-agent-from-pr" => {
                self.open_new_agent_from_pr_prompt();
                Ok(())
            }
            "clone-project" => {
                self.open_clone_project_prompt();
                Ok(())
            }
            "new-agent-from-worktree" => {
                self.create_agent_from_existing_worktree();
                Ok(())
            }
            "manage-projects" => {
                self.open_project_chooser(ProjectChooserIntent::Manage);
                Ok(())
            }
            "manage-worktrees" => {
                self.open_project_chooser(ProjectChooserIntent::ManageWorktrees);
                Ok(())
            }
            "fork-agent" => {
                self.fork_selected_session();
                Ok(())
            }
            "change-agent-provider" => {
                self.open_change_agent_provider_prompt();
                Ok(())
            }
            // The tab commands act on the strip with focus: the dock's terminals, or a terminal
            // row's shells.
            "new-agent-tab" if self.selected_row_first_tab().is_some() => {
                self.add_terminal_row_tab();
                Ok(())
            }
            "new-agent-tab" if self.dock_has_focus() => {
                self.show_companion_terminal();
                Ok(())
            }
            "new-agent-tab" => self.open_new_tab_provider_prompt(),
            "close-tab" if self.dock_has_focus() || self.selected_row_first_tab().is_some() => {
                self.confirm_close_focused_terminal();
                Ok(())
            }
            "close-tab" => {
                self.close_focused_tab_prompt();
                Ok(())
            }
            "stop-agent-tab"
                if self.dock_has_focus() || self.selected_row_first_tab().is_some() =>
            {
                self.set_error(dock::TERMINAL_STOP_REFUSAL);
                Ok(())
            }
            "stop-agent-tab" => {
                self.stop_focused_tab_prompt();
                Ok(())
            }
            "start-new-conversation" => {
                self.start_new_conversation_in_focused_tab();
                Ok(())
            }
            "make-first-tab" if self.selected_row_first_tab().is_some() => {
                self.refuse_make_row_tab_first();
                Ok(())
            }
            "make-first-tab" if self.dock_has_focus() => {
                self.refuse_make_terminal_first();
                Ok(())
            }
            "make-first-tab" => {
                self.make_focused_tab_first();
                Ok(())
            }
            "move-tab-left" if self.dock_has_focus() || self.selected_row_first_tab().is_some() => {
                self.move_dock_terminal(reorder::MoveDir::Up);
                Ok(())
            }
            "move-tab-left" => {
                self.move_focused_tab(reorder::MoveDir::Up);
                Ok(())
            }
            "move-tab-right"
                if self.dock_has_focus() || self.selected_row_first_tab().is_some() =>
            {
                self.move_dock_terminal(reorder::MoveDir::Down);
                Ok(())
            }
            "move-tab-right" => {
                self.move_focused_tab(reorder::MoveDir::Down);
                Ok(())
            }
            "change-default-provider" => {
                self.open_change_default_provider_prompt();
                Ok(())
            }
            "change-project-default-provider" => self.open_change_project_default_provider_prompt(),
            "change-theme" => {
                self.open_change_theme_prompt();
                Ok(())
            }
            "reload-config" => self.reload_config_from_disk(),
            "start-web-server" => {
                self.start_web_server();
                Ok(())
            }
            "start-background-server" => {
                self.start_background_server(BackgroundServerStart::UserRequest);
                Ok(())
            }
            "stop-background-server" => {
                self.stop_background_server();
                Ok(())
            }
            "view-server-log" => {
                self.open_server_log_viewer();
                Ok(())
            }
            "set-tailscale-mode" => {
                self.open_set_tailscale_mode_prompt();
                Ok(())
            }
            "toggle-project-auto-reopen-agents" => self.toggle_project_auto_reopen_agents(),
            "toggle-agent-auto-reopen" => self.toggle_agent_auto_reopen(),
            "configure-startup-command" => self.open_configure_startup_command(),
            "configure-global-env" => {
                self.open_configure_global_env();
                Ok(())
            }
            "configure-project-env" => self.open_configure_project_env(),
            "rerun-startup-command-on-agent" => {
                self.rerun_startup_command_on_agent();
                Ok(())
            }
            "read-startup-command-logs" => self.open_startup_command_logs(),
            "pull-project" => self.refresh_selected_project(),
            "checkout-project-default-branch" => self.checkout_selected_project_default_branch(),
            "change-project-base-branch" => self.change_selected_project_base_branch(),
            "delete-project" => self.delete_selected_project(),
            "remove-project" => {
                self.remove_selected_project();
                Ok(())
            }
            "delete-agent" => {
                self.confirm_delete_selected_session();
                Ok(())
            }
            "rename-agent" => {
                self.open_rename_session();
                Ok(())
            }
            "agent-info" => {
                self.open_agent_info();
                Ok(())
            }
            "show-held-back-variables" => {
                self.show_held_back_variables();
                Ok(())
            }
            "kill-running" => {
                self.open_kill_running();
                Ok(())
            }
            "clear-status-line" => {
                self.clear_status_line();
                Ok(())
            }
            "detach-agent" => {
                self.confirm_detach_selected_session();
                Ok(())
            }
            "recreate-working-copy" => {
                self.confirm_recreate_selected_working_copy();
                Ok(())
            }
            "reconnect-agent" => self.reconnect_selected_session(LaunchView::Minimized),
            "force-reconnect-agent" => self.force_reconnect_agent(),
            "refresh-changes" => {
                self.refresh_changed_files_now();
                Ok(())
            }
            "move-agent-up" => {
                self.move_selected_agent(reorder::MoveDir::Up);
                Ok(())
            }
            "move-agent-down" => {
                self.move_selected_agent(reorder::MoveDir::Down);
                Ok(())
            }
            "move-agent-top" => {
                self.move_selected_agent(reorder::MoveDir::Top);
                Ok(())
            }
            "move-agent-bottom" => {
                self.move_selected_agent(reorder::MoveDir::Bottom);
                Ok(())
            }
            "close-terminal" => {
                self.close_terminal_from_palette();
                Ok(())
            }
            "close-terminal-tabs" => {
                self.confirm_close_terminal_row();
                Ok(())
            }
            "add-terminal-tab" => {
                self.add_terminal_row_tab();
                Ok(())
            }
            "cycle-terminal-layout" => {
                self.cycle_terminal_layout();
                Ok(())
            }
            "filter-agents" => {
                self.filter_agents_from_palette();
                Ok(())
            }
            "move-terminal-up" => {
                self.move_selected_terminal(reorder::MoveDir::Up);
                Ok(())
            }
            "move-terminal-down" => {
                self.move_selected_terminal(reorder::MoveDir::Down);
                Ok(())
            }
            "move-terminal-top" => {
                self.move_selected_terminal(reorder::MoveDir::Top);
                Ok(())
            }
            "move-terminal-bottom" => {
                self.move_selected_terminal(reorder::MoveDir::Bottom);
                Ok(())
            }
            "show-agent" => self.activate_center_agent(OnDormant::Launch, LaunchView::Minimized),
            "show-terminal" => {
                self.show_or_open_first_terminal();
                Ok(())
            }
            "new-terminal-for-agent" => {
                self.new_companion_terminal();
                Ok(())
            }
            "new-terminal-for-project" => {
                self.open_project_chooser(ProjectChooserIntent::ProjectTerminal);
                Ok(())
            }
            "new-standalone-agent" => {
                self.open_new_standalone_agent();
                Ok(())
            }
            "new-standalone-terminal" => {
                self.show_standalone_terminal();
                Ok(())
            }
            "add-project" => {
                self.open_project_browser();
                Ok(())
            }
            "copy-path" => self.copy_selected_path(),
            "open-worktree" => {
                self.open_selected_worktree_in_default_editor();
                Ok(())
            }
            "open-worktree-with" => {
                self.open_worktree_editor_picker();
                Ok(())
            }
            "open-current-pr" => {
                self.open_current_pr_in_browser();
                Ok(())
            }
            "pull-requests" => {
                self.open_pull_requests_modal();
                Ok(())
            }
            "refresh-pull-requests" => {
                self.refresh_selected_pull_requests();
                Ok(())
            }
            "toggle-project" => {
                self.toggle_collapse_selected_project();
                Ok(())
            }
            "toggle-sidebar" => {
                self.panes.left_collapsed = !self.panes.left_collapsed;
                Ok(())
            }
            "toggle-git-pane" => {
                self.panes.right_collapsed = !self.panes.right_collapsed;
                if self.panes.right_collapsed && self.focus == FocusPane::Files {
                    self.focus = FocusPane::Center;
                }
                Ok(())
            }
            "toggle-remove-git-pane" => {
                self.toggle_git_pane_removed();
                Ok(())
            }
            "toggle-always-show-tabs" => {
                self.toggle_always_show_tab_strip();
                Ok(())
            }
            "toggle-hide-finished-prs" => {
                let update = self.engine.toggle_hide_finished_pull_requests();
                self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
                self.apply_reaction(dux_core::engine::EventReaction::Status(update));
                Ok(())
            }
            "toggle-tab-to-agent" => {
                self.toggle_tab_reaches_agent();
                Ok(())
            }
            "toggle-nerd-font-icons" => {
                self.toggle_nerd_font_icons();
                Ok(())
            }
            "help" => {
                self.help_scroll = Some(0);
                Ok(())
            }
            "sort-agents" => {
                self.cycle_agent_sort();
                Ok(())
            }
            "edit-macros" => {
                self.open_edit_macros();
                Ok(())
            }
            "input-debugging" => {
                self.prompt = PromptState::DebugInput {
                    lines: Vec::new(),
                    scroll_offset: 0,
                };
                Ok(())
            }
            "resource-monitor" => {
                self.open_resource_monitor();
                Ok(())
            }
            // Both first-load screens can be opened deliberately even when their `[ui] disable_*`
            // flag is set: the flags suppress only what dux does on its own, never what the user asks.
            "show-welcome-screen" => {
                self.show_welcome_screen_command();
                Ok(())
            }
            "show-release-notes" => {
                self.show_release_notes_command();
                Ok(())
            }
            "toggle-diff-line-numbers" => {
                self.toggle_diff_line_numbers();
                Ok(())
            }
            "recheck-github" => {
                let status = self.engine.request_gh_recheck();
                self.status
                    .set(Instant::now(), status.key, status.tone, status.message);
                Ok(())
            }
            "toggle-github-integration" => {
                self.toggle_github_integration();
                Ok(())
            }
            "toggle-randomized-pet-name-default" => {
                self.toggle_randomized_pet_name_default();
                Ok(())
            }
            "toggle-pr-banner-position" => {
                self.toggle_pr_banner_position();
                Ok(())
            }
            "force-redraw" => {
                self.notes.force_redraw = true;
                self.set_info("Interface redrawn. All screen contents have been repainted.");
                Ok(())
            }
            "" => Ok(()),
            other => {
                self.set_error(dux_core::status_text!["Unknown command: ", q(other)]);
                Ok(())
            }
        }
    }

    /// Show or hide the diff line numbers, save it, and redraw the diff.
    fn toggle_diff_line_numbers(&mut self) {
        self.view_prefs.show_diff_line_numbers = !self.view_prefs.show_diff_line_numbers;
        self.engine.config.ui.show_diff_line_numbers = self.view_prefs.show_diff_line_numbers;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.refresh_current_diff();
        let state = if self.view_prefs.show_diff_line_numbers {
            "enabled"
        } else {
            "disabled"
        };
        let palette_key = self.bindings.label_for(Action::OpenPalette);
        self.set_info(format!(
            "Diff line numbers {state}. Press {palette_key} to open the palette and toggle back."
        ));
    }

    /// Turn the GitHub integration on or off for this session and in the config.
    fn toggle_github_integration(&mut self) {
        let mut candidate = self.engine.config.clone();
        candidate.ui.github_integration = !self.engine.github_integration_enabled;
        let saved = self
            .engine
            .save_config_waited(candidate, "the GitHub integration switch");
        // Still being written, it is taken on with the reload after the write.
        match saved {
            WaitedSave::InTheWay(refusal) => {
                self.set_error(self.engine.terminal_refusal(&refusal));
                return;
            }
            WaitedSave::StillWriting(busy) => {
                self.apply_reaction(dux_core::engine::EventReaction::Status(busy));
                return;
            }
            WaitedSave::Saved | WaitedSave::NotSaved(_) => {}
        }
        self.engine.github_integration_enabled = !self.engine.github_integration_enabled;
        self.engine.config.ui.github_integration = self.engine.github_integration_enabled;
        if self.engine.github_integration_enabled {
            // Off-to-on: re-ask `gh` which hosts it can serve; the status held now predates the
            // login that enabled the integration, and the probe's completion arms the follow-up work.
            self.engine.spawn_gh_status_check();
        } else {
            self.engine.clear_agent_prs();
            self.engine.disarm_pr_sync();
            self.rebuild_left_items();
        }
        let state = if self.engine.github_integration_enabled {
            "enabled"
        } else {
            "disabled"
        };
        match saved {
            WaitedSave::NotSaved(err) => self.set_error(format!(
                "GitHub integration toggled this session, but saving to config failed: {err}"
            )),
            _ => self.set_info(format!("GitHub integration {state}.")),
        }
        // Browsers hold the switch, GitHub availability and the clone dialog's hosts in their
        // bootstrap document, and turning the integration off starts no probe, so they refetch it here.
        self.notify_companion(&dux_core::engine::EventReaction::GithubFactsChanged);
        self.refresh_clone_destination_suggestion();
    }

    /// Flip whether a new agent prompt starts with a random pet name, and save it.
    fn toggle_randomized_pet_name_default(&mut self) {
        self.engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default = !self
            .engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default;
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        let state = if self
            .engine
            .config
            .defaults
            .enable_randomized_pet_name_by_default
        {
            "enabled: new agent prompts start with a random pet name"
        } else {
            "disabled: new agent prompts start empty"
        };
        let palette_key = self.bindings.label_for(Action::OpenPalette);
        self.set_info(format!(
            "Random pet-name defaults {state}. Press {palette_key} to toggle back."
        ));
    }

    /// Move the PR banner between the top and the bottom of the agent pane, and save it.
    fn toggle_pr_banner_position(&mut self) {
        self.view_prefs.pr_banner_at_bottom = !self.view_prefs.pr_banner_at_bottom;
        let pos = if self.view_prefs.pr_banner_at_bottom {
            "bottom"
        } else {
            "top"
        };
        self.engine.config.ui.pr_banner_position = pos.to_string();
        self.engine
            .config_writer
            .save_lazy(self.engine.config.clone());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        self.set_info(format!("PR banner moved to {pos} of agent pane."));
    }

    /// Run the ordinary config reload when a SIGUSR1 has arrived since the last tick, returning
    /// whether one had. It runs on a worker, and the background server reloads with it.
    pub(crate) fn reload_config_on_signal(&mut self) -> bool {
        if !dux_core::reload_signal::take_pending() {
            return false;
        }
        dux_core::logger::info("SIGUSR1 received: reloading config.toml");
        if let Err(err) = self.reload_config_from_disk() {
            self.report_runtime_error("config reload on SIGUSR1 failed", err.as_ref());
        }
        true
    }

    pub(crate) fn reload_config_from_disk(&mut self) -> Result<()> {
        let reaction = self.engine.apply(Command::ReloadConfig)?;
        // Only show the "Reloading…" busy when a reload worker actually spawned: the early-return
        // cases already return a `Status`, and a busy here would clobber it and strand a spinner.
        let spawned = matches!(reaction, dux_core::engine::EventReaction::Nothing);
        self.apply_reaction(reaction);
        if spawned {
            // Mint the reload's keyed busy; the TUI handlers for the applied, adopted and refused
            // reactions resolve it, with the sentence itself authored in the core on the worker lane.
            let op = dux_core::engine::status_op("Reloading config.toml.").resolve_in_handler(
                |o: &TuiConfigReloadOutcome| match o {
                    // Both apply outcomes are authored in `config_reload_status` and posted on the
                    // worker lane, so the op's only job is to dismiss its own spinner.
                    TuiConfigReloadOutcome::Applied | TuiConfigReloadOutcome::ApplyFailed(_) => {
                        dux_core::engine::Final::clear()
                    }
                    TuiConfigReloadOutcome::ValidationFailed => dux_core::engine::Final::error(
                        "Config reload failed. Review the modal before retrying.",
                    ),
                },
            );
            let pending = self.engine.begin_status_op(&op);
            self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
            self.pending_config_reload_op = Some(op);
        }
        Ok(())
    }

    fn open_config_reload_failed_modal(&mut self, error: String) {
        self.prompt = PromptState::ConfigReloadFailed {
            error,
            recover_old_config: false,
            focus: ConfigReloadFailedFocus::Close,
            scroll: 0,
        };
    }

    /// Re-seed the view state this surface caches off `engine.config`: exactly the fields a
    /// browser can write through Preferences. Theme, bindings and pane sizes change only on a reload.
    pub(crate) fn sync_view_state_from_config(&mut self) {
        let ui = &self.engine.config.ui;
        self.view_prefs.pr_banner_at_bottom =
            dux_core::config_effective::effective_pr_banner_position(&ui.pr_banner_position)
                == dux_core::config_effective::PrBannerPosition::Bottom;
        let clear_after = Duration::from_secs(ui.status_clear_seconds.into());
        let hide_right = !ui.show_changes_pane;
        self.status.set_clear_after(clear_after);
        // If the changes pane just became hidden while the Files pane was
        // focused, move focus to the center, matching the toggle.
        self.panes.right_hidden = hide_right;
        if self.panes.right_hidden && self.focus == FocusPane::Files {
            self.focus = FocusPane::Center;
        }
        self.sync_changes_pane_visibility();
    }

    /// Take the view state only a reload changes (bindings, theme, pane sizes, diff line numbers)
    /// from `config`, returning the theme's own warning when it could not be loaded.
    pub(crate) fn take_reload_view_state(&mut self, config: &Config) -> Option<String> {
        let mut bindings = RuntimeBindings::from_keys_config(&config.keys);
        bindings.set_extended_keys(self.extended_keys);
        self.interactive_patterns = bindings.interactive_byte_patterns();
        self.bindings = bindings;

        let (theme, theme_warning) =
            crate::theme::load_or_fallback(&config.ui.theme, &self.engine.paths);
        self.theme = theme;
        self.view_prefs.show_diff_line_numbers = config.ui.show_diff_line_numbers;
        self.left_width_pct = config.ui.left_width_pct;
        self.right_width_pct = config.ui.right_width_pct;
        self.terminal_dock_pct = config.ui.terminal_dock_pct;
        self.staged_pane_height_pct = config.ui.staged_pane_height_pct;
        self.commit_pane_height_pct = config.ui.commit_pane_height_pct;
        theme_warning
    }

    fn apply_reloaded_config(&mut self, config: Config) {
        let theme_warning = self.take_reload_view_state(&config);
        let github_was_enabled = if self.engine.github_integration_enabled {
            dux_core::engine::GithubIntegration::Enabled
        } else {
            dux_core::engine::GithubIntegration::Disabled
        };
        self.engine.github_integration_enabled = config.ui.github_integration;
        let worker_built = self
            .engine
            .reloaded_projects
            .as_ref()
            .map(|reload| reload.built.is_some());
        // The reload worker built and saved the list, so nothing here touches
        // SQLite, git or the config file. Without it the list on screen stays
        // until a reload's worker builds one.
        let rebuild = if let Some(projects) = self.engine.take_reloaded_projects() {
            self.engine.projects = projects;
            self.project_list_reload = ProjectListReload::NotAsked;
            false
        } else {
            match (worker_built, self.project_list_reload) {
                // Not a reload's apply: no worker was asked for a list.
                (None, _) => false,
                // The worker could not read or save the list: asked again once.
                (Some(false), ProjectListReload::AskedAfterAFailedWorker) => {
                    self.project_list_reload = ProjectListReload::NotAsked;
                    dux_core::logger::warn(
                        "the config reload asked for to rebuild the project list could not \
                         build it either; the list stays as it is until the next reload",
                    );
                    false
                }
                // The projects changed while the worker read them: it built a
                // list, so a later failed worker is owed its retry again.
                (Some(true), _) => {
                    self.project_list_reload = ProjectListReload::NotAsked;
                    true
                }
                // The worker could not read or save the list at all.
                (Some(false), ProjectListReload::NotAsked) => true,
            }
        };
        let before = std::mem::replace(&mut self.engine.config, config);
        self.engine.pin_removed_provider_configs(&before, None);
        self.engine.retune_after_config_swap();
        self.run_config_swap_effects(&before, github_was_enabled);
        if let Some(message) = theme_warning {
            self.set_pinned_warning(message);
        }
        if rebuild && self.reload_for_the_project_list() && worker_built == Some(false) {
            // Asked once a worker could not build the list; a follow-up that never
            // starts leaves the next reload to ask again.
            self.project_list_reload = ProjectListReload::AskedAfterAFailedWorker;
        }
    }

    /// Ask for the reload whose worker builds the project list an apply could not
    /// take, quietly, as the reload dux owes after a write of its own. Says
    /// whether a reload was asked for: one already running builds it, and a
    /// writer that will not pause leaves nothing to wait for.
    fn reload_for_the_project_list(&mut self) -> bool {
        if self.engine.reloading {
            // The reload already running builds it.
            return false;
        }
        match self
            .engine
            .reload_after_own_config_write(|engine| engine.apply(Command::ReloadConfig))
        {
            Ok(reaction) => {
                let asked = matches!(reaction, dux_core::engine::EventReaction::Nothing);
                self.apply_reaction(reaction);
                asked
            }
            Err(err) => {
                self.report_runtime_error(
                    "config reload for the project list failed",
                    err.as_ref(),
                );
                false
            }
        }
    }

    /// Everything a reload owes once `engine.config` holds the new config, compared with the
    /// config it replaced: the view, project list, GitHub integration, serve and Tailscale switches.
    pub(crate) fn run_config_swap_effects(
        &mut self,
        before: &Config,
        github: dux_core::engine::GithubIntegration,
    ) {
        self.engine.probe_gh_after_reload(github);
        self.sync_view_state_from_config();

        self.engine.refresh_project_defaults();
        // No project-count clamp here: the flat list indexes agent rows, not projects, and
        // `rebuild_left_items` keeps the cursor on its row, which a reloaded sort or filter moved.
        self.rebuild_left_items();
        self.engine.update_branch_sync_sessions();
        self.engine.retune_pr_sync_after_reload(github);
        self.reload_changed_files();
        self.refresh_current_diff();
        // `[server] serve_while_tui` is both the startup default and a live switch, so a reload
        // that flipped it acts now. Done last, after `engine.config` holds the reloaded values.
        let serving_before = self.background_server_is_serving();
        let wanted = if self.engine.config.server.serve_while_tui {
            crate::app::background_server::ServeWanted::On
        } else {
            crate::app::background_server::ServeWanted::Off
        };
        self.apply_serve_while_tui_setting(wanted);
        // `[server] tailscale` is live too; skipped when this reload just started or stopped the
        // serve, which read the new mode on its way up. Compared with the config before the reload.
        if serving_before
            && self.background_server_is_serving()
            && before.server.tailscale_mode() != self.engine.config.server.tailscale_mode()
        {
            let mode = self.engine.config.server.tailscale_mode();
            self.ask_companion_for_tailscale_mode_for_reload(mode);
        }
        // A config file can hand Tab to the agent while every `focus_next` and `focus_prev` key is
        // typed into the pane, so the load is the only place that can warn it has no keyboard way out.
        if let Some(message) = key_bindings_warning(&self.bindings, &self.engine.config) {
            self.set_warning(message);
        }
    }

    pub(crate) fn open_edit_macros(&mut self) {
        let entries: Vec<(String, String, MacroSurface)> = self
            .engine
            .config
            .macros
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.text.clone(), v.surface))
            .collect();
        self.macro_editor_version =
            Some(dux_core::wire::macros_version(&self.engine.config.macros));
        // Preserve declaration order from config file (IndexMap iteration order).
        self.prompt = PromptState::EditMacros {
            entries,
            selected: 0,
            editing: None,
            pending_delete: None,
        };
    }

    /// Return macros matching `query` and the current surface, name matches before text matches;
    /// an empty query returns every surface match in config order.
    pub(crate) fn filtered_macros(&self, query: &str) -> Vec<(&str, &str)> {
        let surface = self.focused_surface();
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self
                .engine
                .config
                .macros
                .entries
                .iter()
                .filter(|(_, entry)| {
                    dux_core::macros::macro_matches_surface(entry.surface, surface)
                })
                .map(|(name, entry)| (name.as_str(), entry.text.as_str()))
                .collect();
        }
        let mut name_matches = Vec::new();
        let mut text_matches = Vec::new();
        for (name, entry) in &self.engine.config.macros.entries {
            if !dux_core::macros::macro_matches_surface(entry.surface, surface) {
                continue;
            }
            if name.to_lowercase().contains(&needle) {
                name_matches.push((name.as_str(), entry.text.as_str()));
            } else if entry.text.to_lowercase().contains(&needle) {
                text_matches.push((name.as_str(), entry.text.as_str()));
            }
        }
        name_matches.extend(text_matches);
        name_matches
    }

    pub(crate) fn left_items(&self) -> &[LeftItem] {
        &self.left_items_cache
    }

    pub(crate) fn rebuild_left_items(&mut self) {
        // Until the user toggles the Inactive section by hand, auto-manage it: expand when every
        // agent is inactive, collapse once any agent is active.
        if !self.inactive_tail.overridden {
            let has_active = self
                .engine
                .sessions
                .iter()
                .any(|s| matches!(s.status, crate::model::SessionStatus::Active));
            self.inactive_tail.collapsed = has_active;
        }
        // Expire a query-scoped dismissal once the query changes or clears; the derivation below
        // then re-applies.
        let current_query = self.active_filter_query();
        if self
            .inactive_search_dismissed
            .as_deref()
            .is_some_and(|dismissed| current_query.as_deref() != Some(dismissed))
        {
            self.inactive_search_dismissed = None;
        }
        // Derived search expansion: while the query hits the Inactive tail and is not dismissed for
        // it, the tail renders open without mutating the user's collapse preference.
        let effective_collapsed =
            if self.inactive_tail.collapsed && !self.inactive_tail_forced_open() {
                InactiveTail::Collapsed
            } else {
                InactiveTail::Expanded
            };
        // Precompute the "hot" bit per session so the predicate can borrow this Vec while
        // `build_left_items` borrows `self.engine.sessions`.
        let hot: Vec<bool> = self
            .engine
            .sessions
            .iter()
            .map(|s| dux_core::flat_list::agent_is_hot(self.engine.session_status(&s.id)))
            .collect();
        // Precomputed like the hot bits, so the closures below borrow a plain Vec.
        let matches = self.agent_search_matches();
        let has_terminal: Vec<bool> = self
            .engine
            .sessions
            .iter()
            .map(|s| self.session_terminal_count(&s.id) > 0)
            .collect();
        let terminal_ids = self.list_terminal_ids();
        let terminal_facts = self.list_terminal_facts(&terminal_ids);
        let query = self.active_filter_query();
        let terminal_visible: Vec<bool> = terminal_ids
            .iter()
            .map(|id| {
                query.as_deref().is_none_or(|query| {
                    self.terminal_row_strip_tabs(id).iter().any(|tab| {
                        match self.engine.companion_terminals.get(tab) {
                            Some(terminal) => self.terminal_matches_filter(terminal, query),
                            None => self.closing_terminal_matches_filter(tab, query),
                        }
                    })
                })
            })
            .collect();
        let was_on = self.left_cursor_row();
        (self.left_items_cache, self.left_search_order) = build_left_items(
            &self.engine.sessions,
            &terminal_facts,
            effective_collapsed,
            AgentSortMode::from_config_str(&self.engine.config.ui.agent_sort),
            &dux_core::flat_list::AgentRowFacts {
                is_hot: &|i| hot[i],
                is_visible: &|i| matches[i].is_some(),
                has_running_terminal: &|i| has_terminal[i],
            },
            &|t| terminal_visible[t],
            &|i| matches[i].unwrap_or(dux_core::agent_search::AgentMatch::Direct),
        );
        self.left_terminals = terminal_ids;
        self.left_rows = self
            .left_items_cache
            .iter()
            .map(|item| match item {
                LeftItem::Session(index) => LeftRow::Agent(
                    self.engine
                        .sessions
                        .get(*index)
                        .map_or_default(|session| session.id.clone()),
                ),
                LeftItem::Terminal(index) => {
                    LeftRow::Terminal(self.left_terminals.get(*index).cloned().unwrap_or_default())
                }
                LeftItem::InactiveToggle => LeftRow::InactiveToggle,
            })
            .collect();
        self.put_left_cursor_back(was_on);
        // After the cursor is back: it looks up the row ids of the last build.
        self.left_terminal_rows = self
            .left_terminals
            .iter()
            .filter_map(|first| {
                let row = self.engine.terminal_row_id(first)?;
                Some((first.clone(), row.to_string()))
            })
            .collect();
        // A row that closed has no tab left to show.
        let engine = &self.engine;
        self.terminal_row_shown.retain(|row, _| {
            engine.terminal_rows.get(row).is_some() || engine.companion_terminals.contains_key(row)
        });
        self.left_list.built = true;
        self.ensure_selectable_left_item();
    }

    /// What the list sorts each terminal row by, in `terminal_ids` order: the first tab's name,
    /// when its oldest tab opened, its latest output, and whether any of its tabs is busy.
    pub(crate) fn list_terminal_facts<'a>(
        &'a self,
        terminal_ids: &[String],
    ) -> Vec<dux_core::flat_list::TerminalRowFacts<'a>> {
        terminal_ids
            .iter()
            .filter_map(|id| {
                if let Some(dux_core::engine::ClosingShell::Terminal(closing)) =
                    self.engine.closing_state(id)
                {
                    // A row whose every tab is closing sorts by what its tabs
                    // were as they were closed.
                    let tabs: Vec<&dux_core::engine::ClosingTerminal> = self
                        .terminal_row_strip_tabs(id)
                        .iter()
                        .filter_map(|tab| match self.engine.closing_state(tab) {
                            Some(dux_core::engine::ClosingShell::Terminal(terminal)) => {
                                Some(terminal)
                            }
                            Some(dux_core::engine::ClosingShell::Tab(_)) | None => None,
                        })
                        .collect();
                    return Some(dux_core::flat_list::TerminalRowFacts {
                        name: &closing.label,
                        created_at: tabs
                            .iter()
                            .map(|tab| tab.created_at)
                            .min()
                            .unwrap_or(closing.created_at),
                        updated_at: tabs
                            .iter()
                            .map(|tab| tab.updated_at)
                            .max()
                            .unwrap_or(closing.updated_at),
                        busy: false,
                        after_agent: self.engine.terminal_list_after(id),
                    });
                }
                let (id, first) = self.engine.companion_terminals.get_key_value(id)?;
                let tabs: Vec<(&String, &CompanionTerminal)> = self
                    .terminal_row_tabs(id)
                    .iter()
                    .filter_map(|tab| self.engine.companion_terminals.get_key_value(tab))
                    .collect();
                // Last output mapped onto wall clock, or when it was opened before
                // any: the same instant the viewmodel reports as updated.
                let updated = |(tab, terminal): &(&String, &CompanionTerminal)| {
                    self.engine
                        .pty_activity
                        .get(*tab)
                        .map_or(terminal.created_at, |last| {
                            let ago =
                                chrono::Duration::from_std(last.elapsed()).unwrap_or_default();
                            chrono::Utc::now() - ago
                        })
                };
                Some(dux_core::flat_list::TerminalRowFacts {
                    name: &first.label,
                    created_at: tabs
                        .iter()
                        .map(|(_, terminal)| terminal.created_at)
                        .min()
                        .unwrap_or(first.created_at),
                    updated_at: tabs.iter().map(updated).max().unwrap_or(first.created_at),
                    busy: tabs.iter().any(|(tab, _)| {
                        self.engine.terminal_is_working(tab) || self.engine.is_typing(tab)
                    }),
                    after_agent: self.engine.terminal_list_after(id),
                })
            })
            .collect()
    }

    /// How each session, by index, matches the live agent-list filter through the shared core rule;
    /// `None` hides it, and with filter mode off or an empty query all match.
    fn agent_search_matches(&self) -> Vec<Option<dux_core::agent_search::AgentMatch>> {
        use dux_core::agent_search::AgentMatch;
        let everything = || vec![Some(AgentMatch::Direct); self.engine.sessions.len()];
        let query = match &self.agent_filter {
            Some(input) => input.text.as_str(),
            None => return everything(),
        };
        if dux_core::agent_search::normalize_query(query).is_empty() {
            return everything();
        }
        self.engine
            .sessions
            .iter()
            .map(|session| {
                self.with_agent_search_fields(session, |fields| {
                    dux_core::agent_search::match_agent(fields, query)
                })
            })
            .collect()
    }

    /// The line `session`'s row adds under the live filter, saying what matched when it was a
    /// pull request or a repository; `None` with no filter, or when the row matched by name.
    pub(crate) fn agent_search_line(
        &self,
        session: &AgentSession,
    ) -> Option<dux_core::agent_search::MatchLine> {
        let query = self.agent_filter.as_ref()?.text.as_str();
        self.with_agent_search_fields(session, |fields| {
            dux_core::agent_search::match_line(fields, query)
        })
    }

    /// Run `with` on everything the filter searches `session` by.
    fn with_agent_search_fields<T>(
        &self,
        session: &AgentSession,
        with: impl FnOnce(&dux_core::agent_search::AgentSearchFields<'_>) -> T,
    ) -> T {
        use dux_core::agent_search::{AgentSearchFields, SearchRepository};
        let location = agent_search_location(&self.engine, session);
        let pull_requests = self.engine.search_pull_requests(&session.id);
        let own_repo = self.engine.search_repository(&session.id);
        with(&AgentSearchFields {
            title: session.title.as_deref(),
            branch_name: session.branch_name(),
            location: location.as_deref(),
            own_repo: own_repo.map(|own| SearchRepository {
                host: &own.host,
                owner_repo: &own.owner_repo,
            }),
            pull_requests: &pull_requests,
        })
    }

    /// Count the inactive agents visible under the live filter: the number the "Inactive (N)"
    /// toggle reveals, not the raw count of every inactive session.
    pub(crate) fn visible_inactive_count(&self) -> usize {
        let matches = self.agent_search_matches();
        self.engine
            .sessions
            .iter()
            .enumerate()
            .filter(|(index, session)| {
                matches.get(*index).is_some_and(Option::is_some)
                    && dux_core::flat_list::in_inactive_tail(
                        session,
                        dux_core::flat_list::OwnTerminals::from(
                            self.session_terminal_count(&session.id) > 0,
                        ),
                    )
            })
            .count()
    }

    /// The live agent-filter query, normalized, or `None` when filter mode is
    /// off or the query is empty/whitespace (which filters nothing).
    fn active_filter_query(&self) -> Option<String> {
        let raw = self.agent_filter.as_ref()?.text.as_str();
        let query = dux_core::agent_search::normalize_query(raw);
        (!query.is_empty()).then_some(query)
    }

    /// Whether the Inactive tail is held open by the search: a live query with a visible inactive
    /// hit, not dismissed for that query. Pure derivation; the collapse preference is not consulted.
    fn inactive_tail_forced_open(&self) -> bool {
        // The decision is the core's forced-open rule, keyed on the normalized query so a whitespace
        // or case variant of a dismissed query does not resurrect the tail.
        dux_core::quiet_tail::quiet_tail_forced_open(
            self.active_filter_query().as_deref(),
            self.inactive_search_dismissed.as_deref(),
            if self.visible_inactive_count() > 0 {
                dux_core::quiet_tail::QuietHit::Found
            } else {
                dux_core::quiet_tail::QuietHit::NotFound
            },
        )
    }

    /// Enter agent-list filter mode from the palette: bring the Left pane into view and focus it,
    /// since the palette can run from anywhere and the query would otherwise be typed into nothing.
    pub(crate) fn filter_agents_from_palette(&mut self) {
        self.panes.left_collapsed = false;
        self.focus = FocusPane::Left;
        self.open_agent_filter();
    }

    /// The palette's way to close a terminal: the dock's active one while the dock has focus, or
    /// the terminal whose row is selected; anywhere else there is none it could mean.
    pub(crate) fn close_terminal_from_palette(&mut self) {
        if self.focused_terminal_to_close().is_none() {
            self.set_error(
                "Focus an agent's terminal dock, or select a project or standalone terminal in \
                 the agents list, then run close-terminal again to close it.",
            );
            return;
        }
        self.confirm_close_focused_terminal();
    }

    /// The terminal the close binding and `close-terminal` act on: the selected
    /// terminal row's, or the dock's active one while the dock has focus.
    pub(crate) fn focused_terminal_to_close(&self) -> Option<String> {
        if let Some(row) = self.selected_terminal_row() {
            return Some(row);
        }
        (self.focus == FocusPane::Center && self.focused_surface() == SessionSurface::Terminal)
            .then(|| {
                self.selected_terminal_surface_id()
                    .or_else(|| self.part_closing_id(CenterPart::Dock))
            })
            .flatten()
    }

    pub(crate) fn open_agent_filter(&mut self) {
        self.agent_filter = Some(TextInput::new());
        self.rebuild_left_items_for_filter();
    }

    /// Leave agent-list filter mode: clear the query and restore the full list,
    /// keeping a sensible (selectable) selection via `rebuild_left_items`.
    pub(crate) fn close_agent_filter(&mut self) {
        self.agent_filter = None;
        self.rebuild_left_items_for_filter();
    }

    pub(crate) fn is_selectable_left_item(&self, index: usize) -> bool {
        self.left_items()
            .get(index)
            .is_some_and(|item| item.is_selectable())
    }

    /// Whether the item at `index` may be dragged and dropped onto: an agent or terminal row in
    /// the ACTIVE list, never the Inactive tail or its toggle, which is a derived bucket.
    pub(crate) fn is_reorderable_left_item(&self, index: usize) -> bool {
        let items = self.left_items();
        if !matches!(
            items.get(index),
            Some(LeftItem::Session(_) | LeftItem::Terminal(_))
        ) {
            return false;
        }
        match items
            .iter()
            .position(|item| matches!(item, LeftItem::InactiveToggle))
        {
            Some(tail) => index < tail,
            None => true,
        }
    }

    pub(crate) fn next_selectable_left_item_after(&self, index: usize) -> Option<usize> {
        self.left_items()
            .iter()
            .enumerate()
            .skip(index.saturating_add(1))
            .find_map(|(idx, item)| item.is_selectable().then_some(idx))
    }

    pub(crate) fn previous_selectable_left_item_before(&self, index: usize) -> Option<usize> {
        self.left_items()
            .iter()
            .enumerate()
            .take(index)
            .rev()
            .find_map(|(idx, item)| item.is_selectable().then_some(idx))
    }

    pub(crate) fn first_selectable_left_item(&self) -> Option<usize> {
        self.left_items()
            .iter()
            .position(|item| item.is_selectable())
    }

    pub(crate) fn last_selectable_left_item(&self) -> Option<usize> {
        self.left_items()
            .iter()
            .rposition(|item| item.is_selectable())
    }

    /// What the agent cursor is on, read from the list as this surface last
    /// built it.
    fn left_cursor_row(&self) -> LeftCursorOn {
        if !self.left_list.built {
            return LeftCursorOn::Unknown;
        }
        if self.left_list.cursor_parked && self.selected_left >= self.left_rows.len() {
            return LeftCursorOn::Nothing;
        }
        match self.left_rows.get(self.selected_left) {
            Some(row) => LeftCursorOn::Row(row.clone()),
            None if self.left_rows.is_empty() => LeftCursorOn::Nothing,
            None => LeftCursorOn::Unknown,
        }
    }

    /// Put the cursor back on `was_on` in the rebuilt list; a row that is gone leaves the cursor
    /// parked on no row, since only a filter lands it on one.
    fn put_left_cursor_back(&mut self, was_on: LeftCursorOn) {
        match was_on {
            LeftCursorOn::Row(row) => {
                let row = self.terminal_row_moved_to(row);
                if let Some(pos) = self
                    .left_rows
                    .iter()
                    .position(|candidate| *candidate == row)
                {
                    self.selected_left = pos;
                    self.left_list.cursor_parked = false;
                } else {
                    self.park_left_cursor();
                }
            }
            LeftCursorOn::Nothing => self.park_left_cursor(),
            LeftCursorOn::Unknown => {}
        }
    }

    /// `row` as the list names it now. A terminal row is named by its first
    /// open tab, so when that tab closed or moved the row goes by its new first open tab.
    fn terminal_row_moved_to(&self, row: LeftRow) -> LeftRow {
        let LeftRow::Terminal(first) = &row else {
            return row;
        };
        if self.left_rows.contains(&row) {
            return row;
        }
        self.left_terminal_rows
            .get(first)
            .and_then(|row_id| self.engine.terminal_rows.get(row_id))
            .and_then(|moved| {
                moved
                    .tabs
                    .iter()
                    .find(|tab| self.engine.companion_terminals.contains_key(tab.as_str()))
                    .or_else(|| moved.tabs.iter().find(|tab| self.is_closing(tab)))
            })
            .map_or(row, |first| LeftRow::Terminal(first.clone()))
    }

    pub(crate) fn left_cursor_on_a_row(&self) -> Option<usize> {
        (self.selected_left < self.left_items_cache.len()).then_some(self.selected_left)
    }

    fn park_left_cursor(&mut self) {
        self.selected_left = self.left_rows.len();
        self.left_list.cursor_parked = true;
    }

    /// Rebuild the list after a filter change: a hidden row hands the cursor to the row that took
    /// its place, and a parked cursor lands on one.
    pub(crate) fn rebuild_left_items_for_filter(&mut self) {
        let row = self.selected_left;
        self.rebuild_left_items();
        if self.left_list.cursor_parked && self.selected_left >= self.left_rows.len() {
            self.left_list.cursor_parked = false;
            self.selected_left = row;
            self.ensure_selectable_left_item();
        }
    }

    pub(crate) fn ensure_selectable_left_item(&mut self) {
        if self.left_items_cache.is_empty() {
            self.selected_left = 0;
            return;
        }
        if self.left_list.cursor_parked && self.selected_left >= self.left_items_cache.len() {
            return;
        }
        if self.selected_left >= self.left_items_cache.len() {
            self.selected_left = self.left_items_cache.len().saturating_sub(1);
        }
        if self.left_items_cache[self.selected_left].is_selectable() {
            return;
        }
        if let Some(next) = self.next_selectable_left_item_after(self.selected_left) {
            self.selected_left = next;
        } else if let Some(prev) = self.previous_selectable_left_item_before(self.selected_left) {
            self.selected_left = prev;
        }
    }

    /// Advance `config.ui.agent_sort` through the TUI display cycle, persist it and rebuild the
    /// order; this sorts the display only, and a stored web-only `manual` restarts at `active`.
    pub(crate) fn cycle_agent_sort(&mut self) {
        let current = AgentSortMode::from_config_str(&self.engine.config.ui.agent_sort);
        let next = current.next_in_tui_cycle();
        self.engine.set_agent_sort(next.as_config_str());
        self.notify_companion(&dux_core::engine::EventReaction::SettingsChanged);
        // No confirmation: the whole list reorders under the cursor, which is
        // a big and unmistakable change.
        self.rebuild_left_items();
    }

    /// Toggle the flat list's "Inactive" tail open or closed, keeping the cursor on the toggle row
    /// afterward.
    pub(crate) fn toggle_collapse_selected_project(&mut self) {
        // A manual toggle takes over from the auto-manage in `rebuild_left_items`.
        self.inactive_tail.overridden = true;
        if self.inactive_tail_forced_open() {
            // Collapsing a tail the search holds open records the dismissal for this query and
            // collapses the base state too, so clearing the query lands on the state the user chose.
            self.inactive_search_dismissed = self.active_filter_query();
            self.inactive_tail.collapsed = true;
        } else if self.active_filter_query().is_some() && self.inactive_search_dismissed.is_some() {
            // Reopening under the query that was dismissed: drop the dismissal
            // so the derivation applies again.
            self.inactive_search_dismissed = None;
            self.inactive_tail.collapsed = false;
        } else {
            self.inactive_tail.collapsed = !self.inactive_tail.collapsed;
        }
        self.rebuild_left_items();
        if let Some(new_index) = self
            .left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::InactiveToggle))
        {
            self.selected_left = new_index;
        }
    }

    /// The project of the currently-selected agent row; `None` when the selection is not an agent
    /// or the agent's project record is gone. An agent-less project is reached through the chooser.
    pub(crate) fn selected_project(&self) -> Option<&Project> {
        match self.left_items().get(self.selected_left) {
            Some(LeftItem::Session(index)) => {
                self.engine.sessions.get(*index).and_then(|session| {
                    let project_id = session.project_id()?;
                    self.engine
                        .projects
                        .iter()
                        .find(|project| project.id == project_id)
                })
            }
            _ => None,
        }
    }

    /// The agent under the cursor, found by the id its row was built with since the cached index
    /// points into a session list a change made elsewhere may have reordered.
    pub(crate) fn selected_session(&self) -> Option<&AgentSession> {
        let Some(LeftItem::Session(index)) = self.left_items().get(self.selected_left) else {
            return None;
        };
        match self.left_rows.get(self.selected_left) {
            Some(LeftRow::Agent(id)) if self.left_rows.len() == self.left_items_cache.len() => {
                self.engine.session_by_id(id)
            }
            _ => self.engine.sessions.get(*index),
        }
    }

    /// True when the selected agent runs in a dux-created standalone folder with
    /// no git repository, so the Changes pane lists plain files instead of git status.
    pub(crate) fn selected_session_is_plain_folder(&self) -> bool {
        let Some(session) = self.selected_session() else {
            return false;
        };
        self.engine
            .session_git_access(&session.id)
            .is_some_and(|access| access.lists_plain_folder())
    }

    /// True when the selected agent lives in a folder rather than in a managed
    /// worktree, whether or not that folder is a git repository.
    pub(crate) fn selected_session_is_standalone(&self) -> bool {
        self.selected_session()
            .is_some_and(|session| !session.supports_branch_git())
    }

    /// True when the Changes pane is currently shown on screen (not hidden and not
    /// covered by a fullscreen view). Plain folders are read only while this holds.
    pub(crate) fn changes_pane_is_visible(&self) -> bool {
        !self.panes.right_hidden
            && matches!(self.fullscreen_overlay, FullscreenOverlay::None)
            && self.server_log_viewer.is_none()
    }

    /// Keep the engine's plain-folder watch in step with whether the Changes pane
    /// is shown on screen.
    pub(crate) fn sync_changes_pane_visibility(&mut self) {
        let visibility = if self.changes_pane_is_visible() {
            dux_core::engine::ChangesPaneVisibility::Shown
        } else {
            dux_core::engine::ChangesPaneVisibility::Hidden
        };
        self.engine.set_changes_pane_visibility(visibility);
    }

    /// Point the changed-files panel at the selected agent and ask for a read. The git read goes
    /// to a worker, because an inline `git status` sweep would freeze the interface.
    pub(crate) fn reload_changed_files(&mut self) {
        self.sync_changes_pane_visibility();
        let session_id = self.selected_session().map(|s| s.id.clone());
        // Capture the previously-watched session BEFORE `set_watched_session` overwrites it, to
        // tell a genuine focus change from an incidental reload of the already-selected session.
        let previously_watched = self.engine.watched_session_id.clone();
        let focus_change = previously_watched.as_deref() != session_id.as_deref();
        // An incidental reload of the SAME session carries the lists across the read; a focus
        // change keeps the clear, because the old agent's files against the new selection would lie.
        let carried = (!focus_change && session_id.is_some()).then(|| {
            (
                std::mem::take(&mut self.engine.staged_files),
                std::mem::take(&mut self.engine.unstaged_files),
            )
        });
        // The engine sets the watch (cheap, no git) and returns the worktree to
        // compute changed files for.
        let worktree = self.engine.set_watched_session(session_id.as_deref());
        if let Some((staged, unstaged)) = carried {
            self.engine.set_changed_files(staged, unstaged);
        }
        if focus_change {
            // The lists are empty until the new agent's read lands.
            self.changes_tree.lists_for = None;
            self.unstaged_window_start = 0;
            self.staged_window_start = 0;
        }
        if let Some(path) = worktree {
            if focus_change {
                // The pane is empty until the answer lands, so say what it waits for;
                // `apply_changed_files_refresh_outcome` retires this busy.
                let label = session_id
                    .as_deref()
                    .and_then(|id| self.engine.session_by_id(id))
                    .map_or_else(|| "this agent".to_string(), AgentSession::display_label);
                let key = format!("refresh-changes:{}", session_id.as_deref().unwrap_or(""));
                self.begin_changed_files_refresh(
                    key,
                    label,
                    path,
                    ChangedFilesReadVoice::QuietUnlessSlow,
                );
            } else {
                self.engine.spawn_changed_files_refresh(path);
            }
        }
        self.clamp_files_cursor();
        if let Some(sid) = session_id {
            if previously_watched.as_deref() == Some(sid.as_str()) {
                // Incidental reload of the already-focused session → keep the
                // normal background spacing so file ops don't over-poll `gh`.
                self.engine
                    .spawn_pr_check_for_session(&sid, dux_core::engine::PR_CHECK_MIN_INTERVAL);
            } else {
                // Genuine focus change → tight foreground refresh.
                self.engine.spawn_foreground_pr_check(&sid);
            }
        }
    }

    /// Recompute the selected agent's changed files immediately, the user's "look again" since
    /// dux has no file watcher. The git read goes to a worker, never to this thread.
    pub(crate) fn refresh_changed_files_now(&mut self) {
        self.sync_changes_pane_visibility();
        let Some(session) = self.selected_session() else {
            self.set_warning(
                "Select an agent first: refreshing changed files needs a worktree to read.",
            );
            return;
        };
        let session_id = session.id.clone();
        let key = format!("refresh-changes:{session_id}");
        let name = session.display_label();
        let plain_hidden =
            self.selected_session_is_plain_folder() && !self.changes_pane_is_visible();
        // The cheap half: point the watch at the session and empty the lists. No
        // git runs here.
        self.changes_tree.lists_for = None;
        let Some(worktree) = self.engine.set_watched_session(Some(&session_id)) else {
            if plain_hidden {
                self.set_status_text(
                    StatusTone::Warning,
                    dux_core::status_text![
                        "The Changes pane is hidden, so dux is not reading files in ",
                        q(name),
                        ". Show the Changes pane first."
                    ],
                );
                return;
            }
            // Reachable for an agent whose folder git may not be asked about; the reason is
            // the one the engine gives every other refusal, in the agent kind's own words.
            let reason = self
                .engine
                .session_git_access(&session_id)
                .and_then(|access| access.quiet_reason_prose())
                .unwrap_or_else(|| {
                    dux_core::prose::Prose::new()
                        .text(self.engine.folder_repo_status(&session_id).quiet_reason())
                });
            self.set_status_text(
                StatusTone::Warning,
                dux_core::prose::Prose::new()
                    .text("Could not refresh the changed files for ")
                    .quoted(&name)
                    .text(": ")
                    .then(reason)
                    .into(),
            );
            return;
        };
        self.clamp_files_cursor();
        self.begin_changed_files_refresh(key, name, worktree, ChangedFilesReadVoice::Spoken);
        // Refresh the pull-request state on its normal background spacing, as an incidental
        // `reload_changed_files` would, so asking for changed files does not over-poll `gh`.
        self.engine
            .spawn_pr_check_for_session(&session_id, dux_core::engine::PR_CHECK_MIN_INTERVAL);
    }

    /// Show a keyed busy for a changed-files read and hand the read to a worker. A new read that
    /// displaces an older one for a DIFFERENT key retires that key here, since nothing else will.
    fn begin_changed_files_refresh(
        &mut self,
        key: String,
        label: String,
        worktree: PathBuf,
        voice: ChangedFilesReadVoice,
    ) {
        if let Some(previous) = self.pending_changed_files_refresh.take()
            && previous.key != key
        {
            self.status.clear(&previous.key, None);
        }
        let now = Instant::now();
        let announce_at = match voice {
            ChangedFilesReadVoice::Spoken => None,
            ChangedFilesReadVoice::QuietUnlessSlow => Some(now + SLOW_CHANGED_FILES_READ),
        };
        if announce_at.is_none() {
            self.engine.register_status_key(&key);
            self.status.set_scoped(
                now,
                Some(key.clone()),
                StatusTone::Busy,
                changed_files_read_busy(&label),
                dux_core::statusline::StatusScope::All,
                dux_core::statusline::Stickiness::Dismisses,
            );
        }
        self.pending_changed_files_refresh = Some(PendingChangedFilesRefresh {
            key,
            label,
            worktree: worktree.clone(),
            voice,
            announce_at,
        });
        self.engine.spawn_changed_files_refresh(worktree);
    }

    /// Explain an empty Changes pane once a selection-driven read has gone on long enough to be a
    /// wait; called once per run-loop tick, and a read that lands first never gets here.
    pub(crate) fn announce_slow_changed_files_read(&mut self, now: Instant) {
        let Some(pending) = self.pending_changed_files_refresh.as_mut() else {
            return;
        };
        let Some(announce_at) = pending.announce_at else {
            return;
        };
        if now < announce_at {
            return;
        }
        pending.announce_at = None;
        let key = pending.key.clone();
        let message = changed_files_read_busy(&pending.label);
        self.engine.register_status_key(&key);
        self.status.set_scoped(
            now,
            Some(key),
            StatusTone::Busy,
            message,
            dux_core::statusline::StatusScope::All,
            dux_core::statusline::Stickiness::Dismisses,
        );
    }

    /// Resolve the read's keyed busy from the worker's answer, ignoring an event for a different
    /// worktree; the counts reported are the engine's lists, only while the watch is still there.
    pub(crate) fn apply_changed_files_refresh_outcome(
        &mut self,
        worktree: &Path,
        error: Option<String>,
    ) {
        let Some(pending) = self.pending_changed_files_refresh.as_ref() else {
            return;
        };
        if pending.worktree != worktree {
            return;
        }
        let pending = self
            .pending_changed_files_refresh
            .take()
            .expect("checked just above");
        let name = pending.label;
        // The user moved on while git was reading; the engine dropped the answer as stale, so
        // there is nothing to report and retiring the busy with no replacement describes no one else.
        let still_watched = self
            .engine
            .watched_worktree_path()
            .is_some_and(|current| current == pending.worktree);
        if !still_watched {
            self.status.clear(&pending.key, None);
            return;
        }
        match error {
            Some(err) => {
                self.status.set_scoped(
                    Instant::now(),
                    Some(pending.key),
                    StatusTone::Error,
                    dux_core::status_text![
                        "Could not read the changed files for ",
                        q(&name),
                        format!(
                            ": {}. The list stays empty until a read succeeds; dux retries every few seconds.",
                            err.trim().trim_end_matches('.')
                        )
                    ],
                    dux_core::statusline::StatusScope::All,
                    dux_core::statusline::Stickiness::Dismisses,
                );
            }
            None if matches!(pending.voice, ChangedFilesReadVoice::QuietUnlessSlow) => {
                // The pane now shows the answer: retire the spinner (a no-op when the read landed
                // before one was raised) without writing over whatever else the status line says.
                self.status.clear(&pending.key, None);
            }
            None => {
                // Folded folders count by the files inside them.
                let staged = dux_core::model::total_file_count(&self.engine.staged_files);
                let unstaged = dux_core::model::total_file_count(&self.engine.unstaged_files);
                let message: dux_core::status_text::StatusText =
                    if self.selected_session_is_plain_folder() {
                        dux_core::status_text![
                            "Files for ",
                            q(name),
                            format!(
                                " refreshed: {} in this folder.",
                                dux_core::model::count_words(unstaged, "entry", "entries"),
                            )
                        ]
                    } else {
                        dux_core::status_text![
                            "Changed files for ",
                            q(&name),
                            format!(" refreshed: {staged} staged, {unstaged} unstaged.")
                        ]
                    };
                self.status.set_scoped(
                    Instant::now(),
                    Some(pending.key),
                    StatusTone::Info,
                    message,
                    dux_core::statusline::StatusScope::All,
                    dux_core::statusline::Stickiness::Dismisses,
                );
            }
        }
    }

    /// The file or folder under the cursor, which may sit inside an expanded
    /// folder. `None` on a placeholder row (a folder still being listed).
    pub(crate) fn selected_changed_file(&self) -> Option<&ChangedFile> {
        self.selected_changes_row()?.file()
    }

    /// How many rows the focused section shows, expanded folders included.
    pub(crate) fn current_files_len(&self) -> usize {
        self.changes_row_count(self.right_section)
    }

    pub(crate) fn clamp_files_cursor(&mut self) {
        if self.right_section == RightSection::CommitInput {
            return;
        }
        let len = self.current_files_len();
        if len == 0 {
            self.files_index = 0;
        } else if self.files_index >= len {
            self.files_index = len.saturating_sub(1);
        }
    }

    pub(crate) fn has_files_search(&self) -> bool {
        !self.files_search.is_empty()
    }

    pub(crate) fn clear_files_search(&mut self) {
        self.files_search.clear();
        self.files_search_active = false;
    }

    pub(crate) fn update_files_search(&mut self, query: String) -> bool {
        self.files_search.set_text(query);
        if self.files_search.is_empty() {
            return false;
        }
        self.select_files_search_match(0)
    }

    pub(crate) fn advance_files_search_match(&mut self) -> bool {
        let matches = self.files_search_matches();
        if matches.is_empty() {
            return false;
        }

        let current = (self.right_section, self.files_index);
        let next_index = matches
            .iter()
            .position(|candidate| *candidate == current)
            .map_or(0, |index| (index + 1) % matches.len());

        self.apply_files_match(matches[next_index]);
        true
    }

    fn select_files_search_match(&mut self, match_index: usize) -> bool {
        let matches = self.files_search_matches();
        if matches.is_empty() {
            return false;
        }

        let target = matches[match_index.min(matches.len().saturating_sub(1))];
        self.apply_files_match(target);
        true
    }

    fn apply_files_match(&mut self, target: (RightSection, usize)) {
        self.right_section = target.0;
        self.files_index = target.1;
        self.clamp_files_cursor();
    }

    fn files_search_matches(&self) -> Vec<(RightSection, usize)> {
        if self.files_search.is_empty() {
            return Vec::new();
        }

        // Over the rows on screen, so a file inside an expanded folder is
        // found too; a collapsed folder is matched by its own path.
        let needle = self.files_search.text.to_lowercase();
        let mut matches = Vec::new();
        for section in [RightSection::Unstaged, RightSection::Staged] {
            matches.extend(
                self.changes_rows(section)
                    .into_iter()
                    .enumerate()
                    .filter(|(_, row)| {
                        row.file()
                            .is_some_and(|file| file.path.to_lowercase().contains(&needle))
                    })
                    .map(|(index, _)| (section, index)),
            );
        }
        matches
    }

    /// Open the read-only Agent Info modal for the focused agent. Routed through
    /// `PromptState` so `Esc` closes it uniformly with every other prompt.
    pub(crate) fn open_agent_info(&mut self) {
        if let Some(session) = self.selected_session().cloned() {
            let label = session.display_label();
            // A standalone agent has no project, so there is no project default to compare its
            // provider against and the divergence note is simply not written for it.
            let project_default = session
                .project_id()
                .and_then(|project_id| self.engine.projects.iter().find(|p| p.id == project_id))
                .map(|p| p.default_provider.clone());
            self.input_target = InputTarget::None;
            self.fullscreen_overlay = FullscreenOverlay::None;
            let prs: Vec<(String, &crate::model::AgentPr)> = self
                .ordered_prs(&session.id)
                .visible
                .into_iter()
                .map(|pr| (self.engine.pull_request_label(&session.id, pr), pr))
                .collect();
            let directory_missing = if self.engine.folder_repo_status(&session.id)
                != dux_core::git::FolderRepoStatus::Missing
            {
                WorkingCopy::Present
            } else if self.engine.worktree_replaced(&session.id) {
                WorkingCopy::MissingReplaced
            } else {
                WorkingCopy::Missing
            };
            let lines = agent_info_lines(&session, project_default, &prs, directory_missing);
            self.prompt = PromptState::AgentInfo(AgentInfoPrompt {
                title: "Agent Info",
                session_label: label,
                lines,
                paragraphs: Vec::new(),
            });
        } else {
            self.set_error("No agent session selected. Select an agent to see its info.");
        }
    }

    /// Open the read-only list of the variables dux held back from the focused
    /// agent's running tabs.
    pub(crate) fn show_held_back_variables(&mut self) {
        let Some(session) = self.selected_session().cloned() else {
            self.set_error("No agent session selected. Select an agent to see what dux held back.");
            return;
        };
        let tabs = self
            .engine
            .session_view(&session.id)
            .map_or_else(Vec::new, |view| view.tabs);
        let session_id = SessionIdRef::new(&session.id);
        let running: Vec<(String, &[String])> = tabs
            .iter()
            .filter(|tab| tab.has_live_process)
            .map(|tab| {
                let label = self
                    .engine
                    .tab_prose_label(session_id, TabIdRef::new(&tab.id))
                    .unwrap_or_else(|| tab.provider.clone());
                (label, tab.held_back_variables.as_slice())
            })
            .collect();
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.prompt = PromptState::AgentInfo(AgentInfoPrompt {
            title: "Held-back variables",
            session_label: session.display_label(),
            lines: Vec::new(),
            paragraphs: held_back_paragraphs(&running),
        });
    }

    pub(crate) fn open_rename_session(&mut self) {
        if let Some(session) = self.selected_session().cloned() {
            if self
                .engine
                .is_in_flight(&dux_core::engine::InFlightKey::BranchRename(
                    session.id.clone(),
                ))
            {
                self.set_error(
                    "A rename is already in progress for this agent. Wait for it to finish before renaming again.",
                );
                return;
            }
            let branch_named = session.workspace.supports_branch_rename();
            self.input_target = InputTarget::None;
            self.fullscreen_overlay = FullscreenOverlay::None;
            // The field holds the custom name, empty when there is none, with what an empty name
            // falls back to as its placeholder, so clearing it is visibly the way back.
            let fallback = {
                let mut bare = session.clone();
                bare.title = None;
                bare.display_label()
            };
            let current = session.title.clone().unwrap_or_default();
            // Every agent's name follows the same rules, a standalone agent's
            // included, even though no branch is renamed for one.
            let input = TextInput::with_text(current)
                .with_char_map(crate::git::agent_name_char_map)
                .with_placeholder(fallback);
            self.prompt = PromptState::RenameSession {
                open_pr: self.engine.rename_open_pull_request(&session.id),
                session_id: session.id.clone(),
                input,
                rename_branch: false,
                focus: RenameSessionFocus::Input,
                branch_named,
                pushed: false,
            };
            if branch_named {
                self.spawn_rename_pushed_probe(&session.id);
            }
        } else {
            self.set_error("No agent session selected. Select an agent to rename it.");
        }
    }

    /// Ask, off the UI thread, whether the agent's branch has a pushed copy, so the rename dialog
    /// can warn that a branch rename leaves it on the old name. Rendered only by the dialog that asked.
    fn spawn_rename_pushed_probe(&mut self, session_id: &str) {
        let Some(probe) = self.engine.rename_pushed_probe(session_id) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.rename_pushed_rx = Some(rx);
        let session_id = session_id.to_string();
        std::thread::spawn(move || {
            let answer = match probe.branch_is_pushed() {
                Ok(pushed) => Ok(pushed),
                Err(dux_core::engine::PushedProbeFailed::Refused(refused)) => {
                    Err(refused.into_prose())
                }
                Err(dux_core::engine::PushedProbeFailed::Git(_)) => return,
            };
            let _ = tx.send((session_id, answer));
        });
    }

    /// Fold a landed pushed-branch answer into the rename dialog that asked for
    /// it, dropping one that belongs to a dialog since closed for another agent.
    pub(crate) fn drain_rename_pushed_probe(&mut self) {
        let Some(rx) = self.rename_pushed_rx.as_ref() else {
            return;
        };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rename_pushed_rx = None;
                return;
            }
        };
        self.rename_pushed_rx = None;
        if let PromptState::RenameSession {
            session_id, pushed, ..
        } = &mut self.prompt
            && *session_id == answer.0
        {
            match answer.1 {
                Ok(answer) => *pushed = answer,
                // The worktree is not the agent's: no answer about its branch,
                // and the status line says why.
                Err(refused) => self.set_status_text(StatusTone::Warning, refused.into()),
            }
            self.mark_frame_dirty();
        }
    }

    /// Answers whether the rename was taken; a refusal is on the status line.
    pub(crate) fn apply_rename_session(
        &mut self,
        session_id: &str,
        new_name: &str,
        rename: dux_core::engine::BranchRename,
    ) -> bool {
        // The engine owns the whole rename, the branch worker included, so the
        // web's rename runs the same rules and says the same sentences.
        let Some(renamed) = self.row_rename_agent(session_id, new_name, rename) else {
            return false;
        };
        match renamed {
            Ok(reaction) => {
                self.apply_reaction(reaction);
                true
            }
            Err(err) => {
                // A refusal or a worker that never started can still have
                // changed nothing but the list; keep it consistent either way.
                self.rebuild_left_items();
                self.set_error(format!("{err:#}"));
                false
            }
        }
    }

    /// Derives a companion terminal status for a session from the multi-terminal map.
    /// Running if any terminal exists for this session, `NotLaunched` otherwise.
    pub(crate) fn companion_terminal_status(&self, session_id: &str) -> CompanionTerminalStatus {
        if self.session_terminal_count(session_id) > 0 {
            CompanionTerminalStatus::Running
        } else {
            CompanionTerminalStatus::NotLaunched
        }
    }

    pub(crate) fn selected_companion_terminal_status(&self) -> CompanionTerminalStatus {
        self.selected_session()
            .map_or(CompanionTerminalStatus::NotLaunched, |session| {
                self.companion_terminal_status(&session.id)
            })
    }

    pub(crate) fn clear_companion_terminals_for_session(&mut self, session_id: &str) {
        self.engine
            .companion_terminals
            .retain(|_, t| !t.owner.closed_by_session_delete(session_id));
        if let Some(ref id) = self.active_terminal_id
            && !self.engine.companion_terminals.contains_key(id)
        {
            self.active_terminal_id = None;
        }
    }

    /// How many browsers have this agent open, counted by browser rather than socket across its
    /// provider tabs and companion terminals; only a web socket attaches, so it is zero with no serve.
    pub(crate) fn remote_browser_count(&self, session_id: &str) -> usize {
        let scope = dux_core::attachments::Scope {
            agents: [session_id.to_string()].into(),
            ..Default::default()
        };
        self.engine
            .attachments
            .browsers_attached(&scope, std::time::Instant::now())
    }

    /// How many browsers have the one PTY `pty_id` open, counted like
    /// [`Self::remote_browser_count`].
    pub(crate) fn pty_browser_count(&self, pty_id: &str) -> usize {
        let scope = dux_core::attachments::Scope {
            ptys: [pty_id.to_string()].into(),
            ..Default::default()
        };
        self.engine
            .attachments
            .browsers_attached(&scope, std::time::Instant::now())
    }

    /// How many browsers have any tab of the terminal row `first_tab` belongs to open; a terminal
    /// the engine put in no row counts its own browsers.
    pub(crate) fn terminal_row_browser_count(&self, first_tab: &str) -> usize {
        let Some(row_id) = self.engine.terminal_row_id(first_tab) else {
            return self.pty_browser_count(first_tab);
        };
        self.engine.attachments.browsers_attached(
            &self.engine.terminal_row_scope(row_id),
            std::time::Instant::now(),
        )
    }

    pub(crate) fn running_companion_terminal_count(&self) -> usize {
        self.engine.companion_terminals.len()
    }

    /// The project and standalone terminal rows of the agents list, each by its first open tab,
    /// in the rows' own order; the list orders them with the agents.
    pub(crate) fn list_terminal_ids(&self) -> Vec<String> {
        let mut rows: Vec<(u64, String)> = self
            .engine
            .terminal_rows
            .iter()
            .filter_map(|(_, row)| {
                // A row whose every tab is closing is named by its first closing tab.
                let first = row
                    .tabs
                    .iter()
                    .find(|tab| self.engine.companion_terminals.contains_key(tab.as_str()))
                    .or_else(|| row.tabs.iter().find(|tab| self.is_closing(tab)))?;
                Some((row.sort_order, first.clone()))
            })
            .collect();
        // A list terminal the engine put in no row stands as a row of its own.
        rows.extend(
            self.engine
                .companion_terminals
                .iter()
                .filter(|(id, terminal)| {
                    terminal.owner.is_list_row() && self.engine.terminal_row_id(id).is_none()
                })
                .map(|(id, terminal)| (terminal.sort_order, id.clone())),
        );
        rows.sort();
        rows.into_iter().map(|(_, first)| first).collect()
    }

    /// The tab shown for the terminal row the cursor is on, when it is on one:
    /// the tab it showed last, else its first that runs, else its first.
    pub(crate) fn selected_terminal_row(&self) -> Option<String> {
        let first = self.selected_row_first_tab()?;
        let tabs = self.terminal_row_strip_tabs(&first);
        self.terminal_row_shown
            .get(&self.terminal_row_key(&first))
            .filter(|shown| tabs.contains(shown))
            .cloned()
            .or_else(|| {
                tabs.iter()
                    .find(|tab| self.engine.companion_terminals.contains_key(tab.as_str()))
                    .or_else(|| tabs.first())
                    .cloned()
            })
    }

    /// The first tab of the terminal row the cursor is on, the id its row of
    /// the list is built with.
    pub(crate) fn selected_row_first_tab(&self) -> Option<String> {
        match self.left_items().get(self.selected_left) {
            Some(LeftItem::Terminal(index)) => self
                .left_terminals
                .get(*index)
                .filter(|id| self.is_drawn_terminal(id))
                .cloned(),
            _ => None,
        }
    }

    /// The terminal ids in `session_id`'s dock, in dock order.
    pub(crate) fn dock_terminal_ids(&self, session_id: &str) -> Vec<String> {
        let mut ids: Vec<(&String, &CompanionTerminal)> = self
            .engine
            .companion_terminals
            .iter()
            .filter(|(_, terminal)| match terminal.owner.as_ref() {
                TerminalOwnerRef::Session(owner) => owner == session_id,
                TerminalOwnerRef::Project(_) | TerminalOwnerRef::Standalone => false,
            })
            .collect();
        ids.sort_by_key(|(_, terminal)| terminal.sort_order);
        ids.into_iter().map(|(id, _)| id.clone()).collect()
    }

    pub(crate) fn selected_dock_terminal_ids(&self) -> Vec<String> {
        self.selected_session()
            .map_or_default(|session| self.dock_terminal_ids(&session.id))
    }

    /// Whether any of the selected agent's tabs has a live process, which is
    /// what makes it running rather than stopped.
    pub(crate) fn selected_agent_running(&self) -> bool {
        self.selected_session().is_some_and(|session| {
            self.session_tab_ids(&session.id)
                .iter()
                .any(|tab| self.engine.providers.contains_key(TabIdRef::new(tab)))
        })
    }

    /// The selected agent's center layout: agent alone with no terminals or under the take-over
    /// card; a stopped agent with terminals opens on its terminal.
    pub(crate) fn selected_dock_layout(&self) -> DockLayout {
        if self.terminals_hidden_by_card() {
            return DockLayout::Agent;
        }
        self.remembered_dock_layout()
    }

    /// The selected agent's layout as this surface remembers it, which the
    /// take-over card leaves alone for when the row comes back.
    pub(crate) fn remembered_dock_layout(&self) -> DockLayout {
        let Some(session) = self.selected_session() else {
            return DockLayout::Agent;
        };
        if self.dock_strip_ids(&session.id).is_empty() {
            return DockLayout::Agent;
        }
        if let Some((id, layout)) = &self.stopped_layout
            && *id == session.id
        {
            return *layout;
        }
        if !self.selected_agent_running() {
            return DockLayout::Term;
        }
        self.dock_layouts
            .get(&session.id)
            .copied()
            .unwrap_or(DockLayout::Split)
    }

    /// The center parts the selected row's layout draws, top to bottom: a
    /// terminal row draws its terminal alone, an agent its layout's parts.
    pub(crate) fn layout_parts(&self) -> Vec<CenterPart> {
        if self.selected_terminal_row().is_some() {
            return vec![CenterPart::Dock];
        }
        match self.selected_dock_layout() {
            DockLayout::Agent => vec![CenterPart::Main],
            DockLayout::Split => vec![CenterPart::Main, CenterPart::Dock],
            DockLayout::Term => vec![CenterPart::Dock],
        }
    }

    /// The terminal on screen in the dock ended: show its neighbour, right or else left, the way a
    /// browser lands beside a closed tab; with none left the dock goes and the agent shows alone.
    pub(crate) fn land_beside_a_closed_terminal(&mut self, closed: &str) {
        let alive = |id: &str| self.engine.companion_terminals.contains_key(id);
        let neighbour = self.last_dock_strip.as_ref().and_then(|strip| {
            dux_core::agent_tabs::tab_after_close(strip, closed)
                .filter(|id| alive(id))
                .map(str::to_string)
                .or_else(|| strip.iter().find(|id| alive(id)).cloned())
        });
        self.active_terminal_id = neighbour;
        if let Some(first) = self.selected_row_first_tab() {
            if let Some(id) = self
                .active_terminal_id
                .clone()
                .filter(|id| self.terminal_row_tabs(&first).contains(id))
            {
                self.remember_shown_row_tab(&id);
            } else {
                // The closed tab stays in the strip while it closes; the row
                // does not go back to showing it.
                let key = self.terminal_row_key(&first);
                self.terminal_row_shown.remove(&key);
            }
        } else if let Some(session_id) = self.selected_session().map(|s| s.id.clone()) {
            if let Some(id) = self.active_terminal_id.clone() {
                self.dock_active.insert(session_id, id);
            } else {
                self.dock_active.remove(&session_id);
                self.session_surface = SessionSurface::Agent;
            }
        }
        self.part_snapshots.dock.last_id = None;
        self.reconcile_center_target();
    }

    /// Point the center pane at the row under the cursor, run on every selection change and
    /// before every frame, so a terminal that ended or a row that moved is never left aimed at.
    pub(crate) fn reconcile_center_target(&mut self) {
        self.in_row_pass(|app| {
            app.aim_center_at_selected_row();
            // After the aim, so a view held on arriving at a covered row is
            // the one arriving gives, as it is with this surface driving.
            let _ = app.keep_row_view();
        });
    }

    fn aim_center_at_selected_row(&mut self) {
        if let Some(terminal_id) = self.selected_terminal_row() {
            // Held by the row too, so the row keeps showing this tab when its
            // first tab, which the list names it by, changes.
            self.remember_shown_row_tab(&terminal_id);
            if self.active_terminal_id.as_deref() != Some(terminal_id.as_str()) {
                self.active_terminal_id = Some(terminal_id);
                self.part_snapshots.dock.last_id = None;
            }
            if self.session_surface != SessionSurface::Terminal {
                self.session_surface = SessionSurface::Terminal;
            }
            return;
        }
        let Some(session_id) = self.selected_session().map(|session| session.id.clone()) else {
            if self.session_surface == SessionSurface::Terminal
                && self
                    .active_terminal_id
                    .as_ref()
                    .is_none_or(|id| !self.engine.companion_terminals.contains_key(id))
            {
                self.session_surface = SessionSurface::Agent;
            }
            return;
        };
        // A stopped agent's layout is dropped once it runs, but not while its terminal is the part
        // with the keyboard: the remembered layout could hide it and move the keyboard mid-keystroke.
        let typing_into_dock =
            self.focus == FocusPane::Center && self.remembered_focused_part() == CenterPart::Dock;
        if self
            .stopped_layout
            .as_ref()
            .is_some_and(|(id, _)| *id != session_id)
            || (self.selected_agent_running() && !typing_into_dock)
        {
            self.stopped_layout = None;
        }
        // A stopped agent beside its terminals opens on them, and that layout is
        // held until it is dropped above.
        if self.stopped_layout.is_none()
            && !self.selected_agent_running()
            && !self.dock_terminal_ids(&session_id).is_empty()
        {
            self.stopped_layout = Some((session_id.clone(), DockLayout::Term));
        }
        let dock = self.dock_strip_ids(&session_id);
        let current_is_ours = self
            .active_terminal_id
            .as_ref()
            .is_some_and(|id| dock.contains(id));
        if !current_is_ours {
            let remembered = self
                .dock_active
                .get(&session_id)
                .filter(|id| dock.contains(id))
                .cloned();
            // With nothing remembered, a terminal that runs before one that is closing.
            self.active_terminal_id = remembered.or_else(|| {
                dock.iter()
                    .find(|id| self.engine.companion_terminals.contains_key(id.as_str()))
                    .or_else(|| dock.first())
                    .cloned()
            });
            // Another agent's terminal was on screen, so focus starts on this
            // agent, unless its agent part is not drawn at all.
            self.session_surface = SessionSurface::Agent;
        }
        if let Some(active) = self.active_terminal_id.clone() {
            self.dock_active.insert(session_id, active);
        }
        // Under the card the agent is drawn alone, and the part with focus is
        // kept for when the row comes back.
        if self.terminals_hidden_by_card() {
            return;
        }
        // The part being typed into or shown fullscreen keeps the keyboard, whatever the layout
        // draws around it: pane focus is brought in step with it rather than moved off it.
        let surface = if self.input_target != InputTarget::None
            || self.fullscreen_overlay != FullscreenOverlay::None
        {
            self.focused_surface()
        } else {
            match self.selected_dock_layout() {
                DockLayout::Agent => SessionSurface::Agent,
                DockLayout::Term => SessionSurface::Terminal,
                DockLayout::Split => self.session_surface,
            }
        };
        if self.session_surface != surface {
            self.session_surface = surface;
        }
    }

    /// Whether `terminal` passes a live sidebar query through the core matcher, over the same
    /// owner string the row renders, so what matches is what the user is looking at.
    fn terminal_matches_filter(&self, terminal: &CompanionTerminal, query: &str) -> bool {
        dux_core::agent_search::matches_terminal(
            &terminal.label,
            terminal.foreground_cmd.as_deref(),
            &self.terminal_owner_label(terminal),
            &self.terminal_owner_project_name(terminal),
            query,
        )
    }

    /// The owner element on a terminal row's second line, resolved once so the renderer and the
    /// sidebar filter can never disagree about what a row says; exhaustive over the owner kinds.
    pub(crate) fn terminal_owner_label(&self, terminal: &CompanionTerminal) -> String {
        self.owner_label(&terminal.owner, terminal.client.spawn_dir())
    }

    /// [`Self::terminal_owner_label`] for a terminal of `owner` started in
    /// `spawn_dir`, live or closing.
    pub(crate) fn owner_label(&self, owner: &TerminalOwner, spawn_dir: &std::path::Path) -> String {
        match owner {
            // A companion terminal shows `agent@project`; a project terminal
            // shows just the project name (it has no agent).
            TerminalOwner::Session(sid) => self.engine.session_by_id(sid).map_or_else(
                || sid.clone(),
                |s| {
                    let agent = s.display_label();
                    // A standalone agent has no project to qualify the label
                    // with, so the terminal's owner is just the agent's name.
                    match s.project_id().and_then(|project_id| {
                        self.engine.projects.iter().find(|p| p.id == project_id)
                    }) {
                        Some(p) => format!("{agent}@{}", p.name),
                        None => agent,
                    }
                },
            ),
            TerminalOwner::Project(pid) => self
                .engine
                .projects
                .iter()
                .find(|p| &p.id == pid)
                .map_or_else(|| pid.clone(), |p| p.name.clone()),
            // No owner to name, so the row names the directory, home collapsed to `~`: truthful,
            // ellipsizes cleanly as the left element must, and gives the sidebar search something to match.
            TerminalOwner::Standalone => dux_core::home_path::shorten_home(spawn_dir),
        }
    }

    /// The project a terminal belongs to, named, or an empty string when it belongs to none; a
    /// separate search field from the owner label, keeping the TUI's fields identical to the web's.
    fn terminal_owner_project_name(&self, terminal: &CompanionTerminal) -> String {
        self.owner_project_name(&terminal.owner)
    }

    /// [`Self::terminal_owner_project_name`] for a terminal of `owner`.
    pub(crate) fn owner_project_name(&self, owner: &TerminalOwner) -> String {
        let project_id = match owner {
            TerminalOwner::Session(sid) => match self
                .engine
                .session_by_id(sid)
                .and_then(|session| session.project_id())
            {
                Some(project_id) => project_id.to_string(),
                // Either the session is gone, or it is a standalone agent,
                // which belongs to no project. Truthfully empty either way.
                None => return String::new(),
            },
            TerminalOwner::Project(pid) => pid.clone(),
            // Truthfully empty: a standalone terminal belongs to no project.
            TerminalOwner::Standalone => return String::new(),
        };
        self.engine
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .map_or_default(|p| p.name.clone())
    }

    pub(crate) fn session_terminal_count(&self, session_id: &str) -> usize {
        self.engine
            .companion_terminals
            .values()
            // Exhaustive rather than a `matches!`: a new owner kind has to say whether it counts
            // toward an agent's row.
            .filter(|t| match t.owner.as_ref() {
                TerminalOwnerRef::Session(sid) => sid == session_id,
                // A project terminal and a standalone terminal both count toward no agent's row.
                TerminalOwnerRef::Project(_) | TerminalOwnerRef::Standalone => false,
            })
            .count()
    }

    /// The `forward_scroll` setting for the selected terminal surface. Agents resolve it from their
    /// provider config; companion terminals have none, so dux always decides for them.
    pub(crate) fn selected_surface_forward_scroll(&self) -> dux_core::config::ScrollForwarding {
        match self.focused_surface() {
            SessionSurface::Agent => {
                let Some(session) = self.selected_session() else {
                    return dux_core::config::ScrollForwarding::Auto;
                };
                let tab = self.focused_tab_id(&session.id);
                let provider = self
                    .engine
                    .tab_running_provider(session, TabIdRef::new(&tab));
                self.engine
                    .tab_provider_config(TabIdRef::new(&tab), &provider)
                    .forward_scroll
            }
            SessionSurface::Terminal => dux_core::config::ScrollForwarding::Auto,
        }
    }

    /// The center part keyboard commands and typing act on: the dock while an agent's terminal has
    /// focus, the row's own terminal otherwise; the part being typed into or fullscreen wins.
    pub(crate) fn focused_part(&self) -> CenterPart {
        if self.terminals_hidden_by_card() {
            return CenterPart::Main;
        }
        self.remembered_focused_part()
    }

    /// The focused part as this surface remembers it, which the take-over
    /// card leaves alone for when the row comes back.
    fn remembered_focused_part(&self) -> CenterPart {
        match (self.fullscreen_overlay, self.input_target) {
            (FullscreenOverlay::Agent, _) | (_, InputTarget::Agent) => CenterPart::Main,
            (FullscreenOverlay::Terminal, _) | (_, InputTarget::Terminal) => CenterPart::Dock,
            _ => match self.session_surface {
                SessionSurface::Agent => CenterPart::Main,
                SessionSurface::Terminal => CenterPart::Dock,
            },
        }
    }

    /// Which kind of terminal the part with the keyboard draws; every reader asks this rather
    /// than the pane focus, which the part being typed into or shown fullscreen outranks.
    pub(crate) fn focused_surface(&self) -> SessionSurface {
        Self::part_surface(self.focused_part())
    }

    pub(crate) fn part_surface(part: CenterPart) -> SessionSurface {
        match part {
            CenterPart::Main => SessionSurface::Agent,
            CenterPart::Dock => SessionSurface::Terminal,
        }
    }

    /// The pty id `part` draws, or `None` when that part has no live PTY, so it always agrees
    /// with [`Self::part_client`] about whether there is one at all.
    pub(crate) fn part_pty_id(&self, part: CenterPart) -> Option<String> {
        match Self::part_surface(part) {
            SessionSurface::Agent => {
                let session_id = self.selected_session()?.id.clone();
                let tab_id = self.focused_tab_id(&session_id);
                self.engine
                    .providers
                    .contains_key(TabIdRef::new(&tab_id))
                    .then_some(tab_id)
            }
            SessionSurface::Terminal => {
                let id = self.active_terminal_id.as_ref()?;
                self.engine
                    .companion_terminals
                    .contains_key(id)
                    .then(|| id.clone())
            }
        }
    }

    pub(crate) fn part_client(&self, part: CenterPart) -> Option<&PtyClient> {
        match Self::part_surface(part) {
            SessionSurface::Agent => {
                let session_id = self.selected_session()?.id.clone();
                self.engine
                    .providers
                    .get(TabIdRef::new(&self.focused_tab_id(&session_id)))
            }
            SessionSurface::Terminal => {
                let id = self.active_terminal_id.as_ref()?;
                self.engine.companion_terminals.get(id).map(|t| &t.client)
            }
        }
    }

    /// The id that names the focused terminal surface; scroll mode is keyed by it, so scrolling
    /// back in one agent never suppresses typing in another.
    pub(crate) fn selected_terminal_surface_id(&self) -> Option<String> {
        self.part_pty_id(self.focused_part())
    }

    pub(crate) fn selected_terminal_surface_client(&self) -> Option<&PtyClient> {
        self.part_client(self.focused_part())
    }

    /// The geometry last sent to the focused part's pty, or zero when none was:
    /// what a page of scrolling is.
    pub(crate) fn focused_pty_size(&self) -> (u16, u16) {
        self.selected_terminal_surface_id()
            .and_then(|id| self.pty_sizes.get(&id).copied())
            .unwrap_or((0, 0))
    }

    /// Forget every geometry sent, so the next frame sends each drawn part's
    /// size again whether or not it changed.
    pub(crate) fn forget_sent_pty_sizes(&mut self) {
        self.pty_sizes.clear();
        self.part_targets = PartTargets::default();
    }

    // ---- Agent tabs: per-session focused tab, switching, labels ----

    /// The focused tab id for a session: the tab the `slot_tab_id` pointer names, clamped back when
    /// the stored one is gone; the in-process map wins over the persisted `last_focused_tab`.
    pub(crate) fn focused_tab_id(&self, session_id: &str) -> String {
        let session_ref = SessionIdRef::new(session_id);
        match self.focused_tabs.get(session_id) {
            Some(id) if self.engine.is_slot_tab_of(session_ref, TabIdRef::new(id)) => id.clone(),
            Some(id)
                if self
                    .engine
                    .agent_tabs
                    .get(TabIdRef::new(id))
                    .is_some_and(|t| t.session_id == session_id) =>
            {
                id.clone()
            }
            Some(id)
                if matches!(
                    self.engine.closing_state(id),
                    Some(dux_core::engine::ClosingShell::Tab(tab)) if tab.session_id == session_id
                ) =>
            {
                id.clone()
            }
            Some(_) => self.engine.slot_tab_id_of(session_ref).to_string(),
            None => match self.engine.session_by_id(session_id) {
                Some(session) => {
                    let live_extra_ids = self
                        .engine
                        .agent_tabs
                        .values()
                        .filter(|t| t.session_id == session_id)
                        .map(|t| TabIdRef::new(&t.id));
                    session.resolved_focused_tab(live_extra_ids).to_string()
                }
                None => session_id.to_string(),
            },
        }
    }

    /// The effective provider of a session's focused tab (Main resolves to the session's
    /// running/pinned provider), for the center title, caption and scroll-routing config lookup.
    pub(crate) fn focused_tab_provider(&self, session: &AgentSession) -> ProviderKind {
        let tab = self.focused_tab_id(&session.id);
        // The pin -> tab-row -> session.provider chain is `Engine::tab_running_provider`'s, which
        // the other tab-label helper also delegates to, so the two call sites cannot drift.
        self.engine
            .tab_running_provider(session, TabIdRef::new(&tab))
    }

    /// Ordered tab ids for a session as owned strings; the order is the engine's one display
    /// ordering, and this only spells it as `String`.
    pub(crate) fn session_tab_ids(&self, session_id: &str) -> Vec<String> {
        self.engine
            .ordered_tab_ids_for_session(SessionIdRef::new(session_id))
            .into_iter()
            .map(TabId::into_string)
            .collect()
    }

    /// Set the focused tab for a session (Main clears the entry) and force a snapshot and PTY-size
    /// refresh. The choice is persisted best-effort, and a failure there never rolls back the switch.
    pub(crate) fn set_focused_tab(&mut self, session_id: &str, tab_id: &str) {
        // The slot tab is the default focus, so focusing it records "no memory" in the map and the
        // persisted column; the drawn strip is updated too, so a close from the old focus cannot undo it.
        if let Some(drawn) = self.last_tab_strip.as_mut()
            && drawn.session_id == session_id
        {
            drawn.focused = tab_id.to_string();
        }
        let is_slot = self
            .engine
            .is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(tab_id));
        if is_slot {
            self.focused_tabs.remove(session_id);
        } else {
            self.focused_tabs
                .insert(session_id.to_string(), tab_id.to_string());
        }
        // A closing tab has no stored row to come back to after a restart.
        if !self.is_closing(tab_id) {
            let _ = self
                .engine
                .set_last_focused_tab(session_id, (!is_slot).then_some(tab_id));
        }
        self.part_snapshots.main.last_id = None;
        self.forget_sent_pty_sizes();
        self.terminal_selection = None;
        // Switching tabs foregrounds the owning agent, so refresh its PR status.
        self.engine.spawn_foreground_pr_check(session_id);
    }

    /// Drop a session's focused-tab entry (called on session teardown so
    /// stale entries can't leak). Mirrors `clear_companion_terminals_for_session`.
    pub(crate) fn clear_focused_tab_for_session(&mut self, session_id: &str) {
        self.focused_tabs.remove(session_id);
    }

    /// Move focus to the next/previous tab of the selected session (wrapping).
    /// No-op when the session has fewer than two tabs.
    pub(crate) fn focus_tab_relative(&mut self, direction: FocusStep) {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            return;
        };
        let ids = self.strip_tab_ids(&session_id);
        if ids.len() < 2 {
            return;
        }
        let cur = self.focused_tab_id(&session_id);
        let idx = ids.iter().position(|i| *i == cur).unwrap_or(0);
        let next = if direction == FocusStep::Forward {
            (idx + 1) % ids.len()
        } else {
            (idx + ids.len() - 1) % ids.len()
        };
        let target = ids[next].clone();
        self.set_focused_tab(&session_id, &target);
    }

    /// Jump to the nth tab (0-based) of the selected session, if it exists.
    pub(crate) fn focus_tab_index(&mut self, n: usize) {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            return;
        };
        let ids = self.strip_tab_ids(&session_id);
        if let Some(target) = ids.get(n).cloned() {
            self.set_focused_tab(&session_id, &target);
        }
    }

    /// The scroll state of the snapshot currently in the focused part's
    /// buffer, as a [`SelectionOrigin`].
    pub(crate) fn snapshot_selection_origin(&self) -> SelectionOrigin {
        self.part_selection_origin(self.focused_part())
    }

    /// The scroll state of `part`'s snapshot as a [`SelectionOrigin`]; callers stamp it onto a new
    /// selection and pass it back in as the "now" frame when testing live cells.
    pub(crate) fn part_selection_origin(&self, part: CenterPart) -> SelectionOrigin {
        // Read capacity from the client, not config: a live reload never reaches a running PTY, so
        // a raised setting would make a full ring read as unsaturated. Zero means "never saturated".
        let capacity = self
            .part_client(part)
            .map_or(0, dux_core::pty::PtyClient::scrollback_capacity);
        let snapshot = self.part_snapshots.get(part);
        SelectionOrigin {
            history_saturated: capacity > 0 && snapshot.buf.scrollback_total >= capacity,
            grid_generation: snapshot.generation,
            scrollback_offset: snapshot.buf.scrollback_offset,
            scrollback_total: snapshot.buf.scrollback_total,
            grid_size: (snapshot.buf.rows, snapshot.buf.cols),
        }
    }

    /// Refresh the focused part's snapshot. See [`Self::refresh_part_snapshot`].
    pub(crate) fn refresh_snapshot_buf(&mut self) -> bool {
        self.refresh_part_snapshot(self.focused_part())
    }

    /// Refresh `part`'s snapshot from the PTY it draws, reusing the existing cell allocation;
    /// returns `true` when a provider was found and the snapshot was updated.
    pub(crate) fn refresh_part_snapshot(&mut self, part: CenterPart) -> bool {
        let Some(client_id) = self.part_pty_id(part) else {
            return false;
        };
        let collect_links = self.engine.config.capabilities.hyperlinks;
        // Looked up through the engine field alone, so the snapshot can be
        // borrowed beside it.
        let provider = match Self::part_surface(part) {
            SessionSurface::Agent => self.engine.providers.get(TabIdRef::new(&client_id)),
            SessionSurface::Terminal => self
                .engine
                .companion_terminals
                .get(&client_id)
                .map(|terminal| &terminal.client),
        };
        let Some(provider) = provider else {
            return false;
        };
        let snapshot = self.part_snapshots.get_mut(part);
        let switched = snapshot.last_id.as_deref() != Some(&client_id);
        if switched {
            provider.mark_dirty();
            snapshot.last_id = Some(client_id);
        }
        // A rebuild means the grid MOVED. The counter lets `drop_drifted_selection` tell "nothing has
        // happened since this selection was stamped" from "the grid moved an unknown distance".
        if provider.snapshot_into(
            &mut snapshot.buf,
            if collect_links {
                dux_core::pty::Hyperlinks::Collect
            } else {
                dux_core::pty::Hyperlinks::Skip
            },
        ) {
            snapshot.generation = snapshot.generation.wrapping_add(1);
        }
        if switched {
            self.retire_stamps_on_part(part);
        }
        true
    }

    /// Retire what was stamped against `part`'s previous grid: the selection, a withheld link press
    /// and the repeat-open guard, so switching away and back cannot hand the record a matching grid.
    fn retire_stamps_on_part(&mut self, part: CenterPart) {
        if self
            .terminal_selection
            .as_ref()
            .is_none_or(|selection| selection.part == part)
        {
            self.terminal_selection = None;
        }
        if self
            .pending_link_click
            .as_ref()
            .is_none_or(|press| press.part == part)
        {
            self.pending_link_click = None;
            self.last_link_open = None;
        }
    }
}

#[cfg(test)]
pub(crate) use dux_core::project_browser::load_projects;

// Sync-direct by design: bootstrap/reload-worker project-sync runs before/outside the queue.
pub(crate) fn persist_runtime_projects_to_config_and_store(
    projects: &[Project],
    config: &mut Config,
    paths: &DuxPaths,
    session_store: &SessionStore,
) -> Result<()> {
    let existing_projects = config.projects.clone();
    let stored_project_configs = projects
        .iter()
        .map(|project| runtime_project_to_config(project, &existing_projects))
        .collect::<Vec<_>>();
    let config_project_configs = stored_project_configs
        .iter()
        .cloned()
        .map(|mut project| {
            project.leading_branch = None;
            project
        })
        .collect::<Vec<_>>();

    let stored_projects = session_store.load_projects()?;
    for (index, project_config) in stored_project_configs.iter().enumerate() {
        let stored_project = stored_projects.iter().find(|stored| {
            stored.id == project_config.id || same_expanded_project_path(stored, project_config)
        });
        if stored_project != Some(project_config) {
            session_store.upsert_project_at(project_config, usize_to_i64(index))?;
        }
    }

    if config.projects != config_project_configs {
        // Only the projects change here, so only they are written, against the config as read;
        // a key set on disk since then is left alone.
        let base = config.clone();
        config.projects = config_project_configs;
        let written = dux_core::config_write::save_config_three_way(
            &paths.config_path,
            Some(dux_core::config_write::SaveBase::read(&base)),
            config,
            dux_core::config_write::Durability::Fsync,
        )?;
        // The file is now this text: what a later save compares with.
        config.source_text =
            dux_core::config_write::source_after_sync(&base.source_text, &written, config);
    }

    Ok(())
}

// Sync-direct by design: bootstrap/reload-worker project-sync runs before/outside the queue.
pub(crate) fn sync_config_projects_with_store(
    config: &mut Config,
    paths: &DuxPaths,
    session_store: &SessionStore,
) -> Result<()> {
    // The reconciliation decision is the core's `reconcile_config_projects`, shared with the web
    // bootstrap; only persisting is a surface concern. Three-way, so it writes only changed projects.
    let base = config.clone();
    let mut written: Option<String> = None;
    dux_core::config_sync::reconcile_config_projects(config, session_store, |config| {
        written = Some(dux_core::config_write::save_config_three_way(
            &paths.config_path,
            Some(dux_core::config_write::SaveBase::read(&base)),
            config,
            dux_core::config_write::Durability::Fsync,
        )?);
        Ok(())
    })?;
    // The file is now this text: what a later save compares with.
    if let Some(text) = written {
        config.source_text =
            dux_core::config_write::source_after_sync(&base.source_text, &text, config);
    }
    Ok(())
}

/// Resolve and bind local-mode addresses (loopback and Tailscale) and return the listeners, so there
/// is no rebind race. A required loopback bind failure fails the pre-flight; Tailscale is best-effort.
fn preflight_server_listeners(
    port: u16,
    tailscale_ip: Option<std::net::IpAddr>,
) -> Result<(Vec<std::net::TcpListener>, Vec<String>, Vec<String>)> {
    bind_preflight_addrs(&dux_core::config::local_addrs(port, tailscale_ip))
}

/// How many times a pre-flight on port 0 picks a port before a clash is reported like any other;
/// every attempt is a fresh port, so a second clash in a row is unusual.
const PREFLIGHT_PORT_PICKS: usize = 5;

type Preflight = (Vec<std::net::TcpListener>, Vec<String>, Vec<String>);

/// The binding half of [`preflight_server_listeners`], over a given plan.
fn bind_preflight_addrs(addrs: &[dux_core::config::PlanAddr]) -> Result<Preflight> {
    bind_preflight_addrs_with(addrs, std::net::TcpListener::bind)
}

/// [`bind_preflight_addrs`] over a given bind, so a test can place the kernel's pick. On port 0 a
/// clash on the picked port starts the pick over, up to [`PREFLIGHT_PORT_PICKS`] times.
fn bind_preflight_addrs_with(
    addrs: &[dux_core::config::PlanAddr],
    mut bind: impl FnMut(std::net::SocketAddr) -> std::io::Result<std::net::TcpListener>,
) -> Result<Preflight> {
    let mut attempt = 1;
    loop {
        match bind_preflight_once(addrs, &mut bind) {
            Err(PreflightFailure::PickedPortTaken(_)) if attempt < PREFLIGHT_PORT_PICKS => {
                attempt += 1;
            }
            Err(PreflightFailure::PickedPortTaken(err) | PreflightFailure::Refused(err)) => {
                return Err(err);
            }
            Ok(bound) => return Ok(bound),
        }
    }
}

enum PreflightFailure {
    /// A required leg clashed on a port the kernel picked for this attempt.
    PickedPortTaken(anyhow::Error),
    Refused(anyhow::Error),
}

fn bind_preflight_once(
    addrs: &[dux_core::config::PlanAddr],
    bind: &mut impl FnMut(std::net::SocketAddr) -> std::io::Result<std::net::TcpListener>,
) -> std::result::Result<Preflight, PreflightFailure> {
    let mut listeners = Vec::with_capacity(addrs.len());
    let mut urls = Vec::with_capacity(addrs.len());
    let mut warnings = Vec::new();
    let mut picked_port = None;
    for plan_addr in addrs {
        let mut addr = plan_addr.addr();
        let mut on_picked_port = false;
        if addr.port() == 0
            && let Some(port) = picked_port
        {
            addr.set_port(port);
            on_picked_port = true;
        }
        match bind(addr) {
            Ok(listener) => {
                let bound = listener.local_addr().unwrap_or(addr);
                picked_port.get_or_insert(bound.port());
                urls.push(format!("http://{bound}"));
                listeners.push(listener);
            }
            Err(err) if plan_addr.skips_bind_failure(&err) => {
                dux_core::logger::debug(&format!(
                    "[server] not serving on {addr}: this machine has no IPv6 ({err})"
                ));
            }
            Err(err) if plan_addr.is_required() => {
                let error = anyhow::anyhow!(
                    "could not start the web server: {err} \
                     (is something already listening on {addr}?)"
                );
                if on_picked_port && err.kind() == std::io::ErrorKind::AddrInUse {
                    dux_core::logger::debug(&format!(
                        "[server] {addr} is taken on the port the system picked; picking again"
                    ));
                    return Err(PreflightFailure::PickedPortTaken(error));
                }
                // Loopback is required: log the failing address, then fail the pre-flight so the TUI
                // surfaces the error and stays up.
                dux_core::logger::error(&format!("[server] {error}"));
                return Err(PreflightFailure::Refused(error));
            }
            Err(err) => {
                // Tailscale leg (best-effort): drop it, warn, serve loopback-only.
                // The same words `dux server` prints for the same failure.
                let warning = dux_core::serve_log::tailscale_bind_warning(addr, &err);
                dux_core::logger::warn(&format!("[server] {warning}"));
                warnings.push(warning);
            }
        }
    }
    Ok((listeners, urls, warnings))
}

// The project-reconciliation helpers live in core `dux_core::config_sync` and are reached through
// `sync_config_projects_with_store`; the re-exports below serve the other TUI callers.
pub(crate) use dux_core::config_sync::portable_project_path;
use dux_core::config_sync::{expanded_project_path, same_expanded_project_path};

pub(crate) fn runtime_project_to_config(
    project: &Project,
    existing_projects: &[crate::config::ProjectConfig],
) -> crate::config::ProjectConfig {
    let path = existing_projects
        .iter()
        .find(|existing| {
            existing.id == project.id
                && expanded_project_path(existing).is_some_and(|expanded| expanded == project.path)
        })
        .map_or_else(
            || portable_project_path(&project.path),
            |existing| existing.path.clone(),
        );

    crate::config::ProjectConfig {
        id: project.id.clone(),
        path,
        name: Some(project.name.clone()),
        default_provider: project
            .explicit_default_provider
            .as_ref()
            .map(|provider| provider.as_str().to_string()),
        leading_branch: project.leading_branch.clone(),
        auto_reopen_agents: project.auto_reopen_agents,
        startup_command: project.startup_command.clone(),
        env: project.env.clone(),
    }
}

/// Enter raw mode and the alternate screen and build the terminal on them, without ratatui's panic
/// hook (which restores the host terminal on a panic on any thread). [`App::run`]'s teardown undoes it.
fn enter_tui_terminal() -> std::io::Result<crate::screen_backend::ScreenTerminal> {
    crossterm::terminal::enable_raw_mode()?;
    execute!(stdout(), crossterm::terminal::EnterAlternateScreen)?;
    crate::screen_backend::screen_terminal()
}

/// Turn off the input modes [`App::run`] turns on beside raw mode and the alternate screen, which
/// `ratatui::restore` does not know about.
fn disable_input_modes() {
    write_disable_input_modes(&mut stdout(), &crate::host_keys::HOST_KEYS);
}

/// The bytes of [`disable_input_modes`], written to `out`: the extended-key switch-off first, so the
/// pop lands on the alternate screen, then the input modes; write errors are ignored.
pub(crate) fn write_disable_input_modes(
    out: &mut impl std::io::Write,
    record: &crate::host_keys::HostKeysRecord,
) {
    crate::host_keys::write_switch_off(out, record);
    let _ = execute!(
        out,
        DisableMouseCapture,
        DisableFocusChange,
        DisableBracketedPaste
    );
}

fn log_host_keys_plan(plan: &crate::host_keys::Plan) {
    match &plan.log {
        Some((crate::host_keys::LogLevel::Warn, line)) => logger::warn(line),
        Some((crate::host_keys::LogLevel::Info, line)) => logger::info(line),
        None => {}
    }
}

/// The thread [`App::run`] draws the terminal UI on.
static TUI_THREAD: Mutex<Option<thread::ThreadId>> = Mutex::new(None);

fn register_tui_thread() {
    *TUI_THREAD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(thread::current().id());
}

/// Whether a panic on `thread` ends the terminal UI: only the UI thread's does, since a worker's
/// panic ends that worker and the UI keeps drawing on a terminal that must stay set up.
fn panic_takes_the_tui_down(thread: thread::ThreadId) -> bool {
    *TUI_THREAD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        == Some(thread)
}

/// Make a panic that ends the terminal UI hand the host terminal back: input modes off, alternate
/// screen left, raw mode off, before the panic message is printed. Installed once per process.
fn install_terminal_restore_panic_hook() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    register_tui_thread();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if panic_takes_the_tui_down(thread::current().id()) {
                disable_input_modes();
                ratatui::restore();
                // The process is on its way out: a bounded git, gh or
                // tailscale call in a group of its own would outlive it.
                dux_core::kill_live_child_groups();
            }
            previous(info);
        }));
    });
}

/// Stops every agent, terminal and clone and finishes the worktree removals of
/// deleted agents, saying each step through `say`. The flag is cleared first so
/// the signal that triggered the quit is not taken for a second one; a second
/// interrupt then cuts both waits short.
fn wind_down_for_quit(
    engine: &mut dux_core::engine::Engine,
    grace: std::time::Duration,
    abort: &AtomicBool,
    mut say: impl FnMut(&str),
) {
    let agents = engine.providers.len();
    let terminals = engine.companion_terminals.len();
    abort.store(false, Ordering::SeqCst);
    if agents + terminals > 0 {
        say(&dux_core::engine::format_shutdown_start(
            agents, terminals, grace,
        ));
        // Stops the clones too.
        let report = engine.shutdown_children_waiting(grace, Some(abort), || {});
        say(&dux_core::engine::format_shutdown_result(&report));
    } else {
        let closing = engine.closing_programs_left();
        if closing.is_empty() {
            engine.stop_clones();
        } else {
            // Programs a person closed share the quit's wait, said so it is
            // never silent.
            say(&dux_core::engine::format_closing_wait_start(closing, grace));
            engine.shutdown_children_waiting(grace, Some(abort), || {});
        }
    }
    // The removals of deleted agents are finished with or without children to
    // stop; the wait says so, so a quit that lingers is never silent.
    engine.finish_pending_worktree_removals(Some(abort), || {}, |note| say(note.text()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::model::{PrInfo, PrState};
    use crossterm::event::{MouseButton, MouseEventKind};
    use std::collections::BTreeMap;

    #[test]
    fn only_a_panic_on_the_terminal_ui_thread_restores_the_terminal() {
        register_tui_thread();
        assert!(panic_takes_the_tui_down(thread::current().id()));
        let worker = thread::spawn(|| thread::current().id())
            .join()
            .expect("worker thread");
        assert!(!panic_takes_the_tui_down(worker));

        // The panic hook and the normal exit both hand the terminal back
        // through `disable_input_modes`, so one record's teardown bytes are
        // the same on either path: the pop and the tmux reset, each once.
        let record = crate::host_keys::HostKeysRecord::new();
        crate::host_keys::switch_on_kitty(&mut Vec::new(), &record).expect("write");
        crate::host_keys::switch_on_tmux(&mut Vec::new(), &record).expect("write");
        let mut first = Vec::new();
        write_disable_input_modes(&mut first, &record);
        let count = |haystack: &[u8], needle: &[u8]| {
            haystack
                .windows(needle.len())
                .filter(|w| *w == needle)
                .count()
        };
        assert_eq!(count(&first, crate::host_keys::KITTY_POP), 1, "{first:?}");
        assert_eq!(count(&first, crate::host_keys::TMUX_RESET), 1, "{first:?}");
        let mut second = Vec::new();
        write_disable_input_modes(&mut second, &record);
        assert_eq!(count(&second, crate::host_keys::KITTY_POP), 0);
        assert_eq!(count(&second, crate::host_keys::TMUX_RESET), 0);
        let mut quiet = Vec::new();
        write_disable_input_modes(&mut quiet, &crate::host_keys::HostKeysRecord::new());
        assert_eq!(second, quiet, "only the input modes are left to switch off");
    }

    /// Each force redraw starts its own tmux probe; an answer from an older
    /// one arriving last is ignored, or it would switch tmux back.
    #[test]
    fn a_tmux_probe_answer_from_an_older_probe_is_ignored() {
        use crate::host_keys::TmuxReport;
        use dux_core::config::ExtendedKeysMode;
        let mut app = test_support::test_app(test_support::default_bindings());
        app.host_keys.host = crate::host_keys::Host::Tmux;
        let record = crate::host_keys::HostKeysRecord::new();
        let older = app.host_keys.probes.start();
        let newer = app.host_keys.probes.start();
        app.apply_tmux_report_to(
            &mut Vec::new(),
            &record,
            older,
            ExtendedKeysMode::On,
            Some(TmuxReport::XtermFormat),
        );
        assert_eq!(app.host_keys.last_tmux_report, None);
        assert_ne!(app.status.tone(), StatusTone::Warning);

        let off = TmuxReport::ExtendedKeysOff { needs_format: true };
        app.apply_tmux_report_to(
            &mut Vec::new(),
            &record,
            newer,
            ExtendedKeysMode::On,
            Some(off.clone()),
        );
        assert_eq!(app.host_keys.last_tmux_report, Some(off));
        assert_eq!(app.status.tone(), StatusTone::Warning);
    }

    /// The tmux warning quotes the lines the user must add to their tmux.conf, so
    /// each is a chip rather than words inside a flattened sentence.
    #[test]
    fn the_tmux_extended_keys_warning_draws_its_tmux_conf_lines_as_chips() {
        use crate::host_keys::TmuxReport;
        use dux_core::config::ExtendedKeysMode;
        let mut app = test_support::test_app(test_support::default_bindings());
        app.host_keys.host = crate::host_keys::Host::Tmux;
        let record = crate::host_keys::HostKeysRecord::new();
        let probe = app.host_keys.probes.start();
        app.apply_tmux_report_to(
            &mut Vec::new(),
            &record,
            probe,
            ExtendedKeysMode::On,
            Some(TmuxReport::XtermFormat),
        );
        let (_, _, warning) = app
            .status
            .most_recent_tui_status()
            .expect("the warning is on the line");
        let names: Vec<&str> = warning
            .segments()
            .unwrap_or_else(|| panic!("flattened warning {:?}", warning.message()))
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert!(
            names.contains(&"set -s extended-keys-format csi-u") && names.contains(&"force-redraw"),
            "{names:?}"
        );
    }

    /// Every ready answer asks tmux again, the bit already set or not, so a
    /// force redraw restores a pane whose mode was reset since; and nothing is
    /// written when this run's host is not a verified tmux.
    #[test]
    fn every_ready_tmux_answer_asks_tmux_again_only_under_a_verified_tmux() {
        use crate::host_keys::{HostKeysRecord, TMUX_REQUEST, TmuxReport};
        use dux_core::config::ExtendedKeysMode;
        let mut app = test_support::test_app(test_support::default_bindings());
        let record = HostKeysRecord::new();
        let mut out = Vec::new();
        let probe = app.host_keys.probes.start();
        app.apply_tmux_report_to(
            &mut out,
            &record,
            probe,
            ExtendedKeysMode::Auto,
            Some(TmuxReport::Ready),
        );
        assert_eq!(out, Vec::<u8>::new(), "an unverified host is left alone");
        assert!(!record.current().tmux_extended);

        app.host_keys.host = crate::host_keys::Host::Tmux;
        for _ in 0..2 {
            let probe = app.host_keys.probes.start();
            app.apply_tmux_report_to(
                &mut out,
                &record,
                probe,
                ExtendedKeysMode::Auto,
                Some(TmuxReport::Ready),
            );
        }
        assert_eq!(out, [TMUX_REQUEST, TMUX_REQUEST].concat());
        assert!(record.current().tmux_extended);
    }

    /// A spoken changed-files read is live for as long as its busy shows, so a
    /// slow `git status` keeps its spinner rather than being called timed out.
    #[test]
    fn a_spoken_changed_files_read_is_live_until_it_lands() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let worktree = tempfile::tempdir().expect("worktree");
        let path = worktree.path().to_path_buf();
        *app.engine.watched_worktree.lock().unwrap() = Some(path.clone());
        let key = "refresh-changes:test".to_string();
        app.begin_changed_files_refresh(
            key.clone(),
            "agent".to_string(),
            path,
            ChangedFilesReadVoice::Spoken,
        );
        assert!(app.engine.status_op_is_live(&key));
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.pending_changed_files_refresh.is_some() && Instant::now() < deadline {
            app.drain_events();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            app.pending_changed_files_refresh.is_none(),
            "the read landed"
        );
        assert!(!app.engine.status_op_is_live(&key));
    }

    /// The watched worktree is plain data, so a thread that panicked while
    /// holding its lock leaves it readable: a failed read is still reported.
    #[test]
    fn a_poisoned_watch_still_reports_a_failed_changed_files_read() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let path = PathBuf::from("/tmp/watched-worktree");
        *app.engine.watched_worktree.lock().unwrap() = Some(path.clone());
        let watched = Arc::clone(&app.engine.watched_worktree);
        let _ = thread::spawn(move || {
            let _guard = watched.lock().unwrap();
            panic!("poison the watch");
        })
        .join();
        assert!(app.engine.watched_worktree.is_poisoned());
        app.pending_changed_files_refresh = Some(PendingChangedFilesRefresh {
            key: "refresh-changes:test".to_string(),
            label: "agent".to_string(),
            worktree: path.clone(),
            voice: ChangedFilesReadVoice::Spoken,
            announce_at: None,
        });
        app.apply_changed_files_refresh_outcome(&path, Some("git broke".to_string()));
        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            app.status.text().contains("git broke"),
            "{}",
            app.status.text()
        );
    }

    /// A changed-files read whose worker never starts still gets its keyed
    /// busy a final: the engine answers for the worker.
    #[test]
    fn a_changed_files_read_that_never_starts_gives_its_busy_a_final() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let worktree = tempfile::tempdir().expect("worktree");
        let path = worktree.path().to_path_buf();
        *app.engine.watched_worktree.lock().unwrap() = Some(path.clone());
        let key = "refresh-changes:test".to_string();
        dux_core::engine::fail_next_worker_spawn();
        app.begin_changed_files_refresh(
            key.clone(),
            "agent".to_string(),
            path,
            ChangedFilesReadVoice::Spoken,
        );
        app.drain_events();
        let open: Vec<_> = app
            .status
            .snapshot()
            .into_iter()
            .filter(|status| status.key.as_deref() == Some(key.as_str()) && status.tone == "busy")
            .collect();
        assert!(open.is_empty(), "the read's busy got a final: {open:?}");
        assert!(app.pending_changed_files_refresh.is_none());
        assert!(!app.engine.status_op_is_live(&key));
    }

    /// Every command the palette lists must reach an arm of `execute_command`,
    /// never the catch-all that reports it as unknown. Each name runs on a
    /// fresh app, so one command's state cannot hide another's miss.
    #[test]
    fn every_palette_command_reaches_a_real_arm() {
        let mut missing = Vec::new();
        for command in dux_core::palette::PALETTE_COMMANDS {
            let mut app = test_support::test_app(test_support::default_bindings());
            // Both ways to serve refuse early while a flip is starting, so the
            // sweep never binds a port or detects Tailscale.
            app.serving.flip_preflight_pending = true;
            // An `Err` is a real arm refusing on this bare fixture; only the
            // catch-all's status says the name was never matched.
            let _ = app.execute_command(command.name);
            if let Some((_, message)) = app.status.most_recent_tui()
                && message.contains("Unknown command")
            {
                missing.push(command.name);
            }
        }
        assert!(
            missing.is_empty(),
            "palette commands with no execute_command arm: {missing:?}"
        );
    }

    #[test]
    fn the_palette_opens_the_agent_filter_in_view_and_focused() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.focus = FocusPane::Center;
        app.panes.left_collapsed = true;

        app.execute_command("filter-agents").unwrap();

        assert!(app.agent_filter.is_some(), "the filter must be open");
        assert_eq!(app.focus, FocusPane::Left, "typing must reach the filter");
        assert!(!app.panes.left_collapsed, "the filter must be on screen");
    }

    #[test]
    fn the_palette_asks_before_closing_the_terminal_in_a_focused_dock() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.show_companion_terminal();

        app.execute_command("close-terminal").unwrap();

        assert!(
            matches!(app.prompt, PromptState::ConfirmDeleteTerminal { .. }),
            "expected the close-terminal confirmation, got {:?}",
            app.prompt
        );
    }

    #[test]
    fn the_palette_asks_before_closing_the_terminal_on_a_selected_row() {
        let mut app = test_support::test_app(test_support::default_bindings());
        test_support::add_terminal(&mut app, "term-1", TerminalOwner::Standalone);
        app.reselect_left_terminal("term-1");
        app.focus = FocusPane::Left;

        app.execute_command("close-terminal").unwrap();

        assert!(
            matches!(
                &app.prompt,
                PromptState::ConfirmDeleteTerminal { terminal_id, .. } if terminal_id == "term-1"
            ),
            "expected the close confirmation for the selected row, got {:?}",
            app.prompt
        );
    }

    #[test]
    fn the_palette_refuses_to_close_a_terminal_the_user_is_not_on() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.show_companion_terminal();
        // The agent's row, not its dock: no terminal is the one the user means.
        app.focus = FocusPane::Left;

        app.execute_command("close-terminal").unwrap();

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.text().contains(
                "Focus an agent's terminal dock, or select a project or standalone terminal"
            ),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn the_palette_asks_before_checking_out_the_default_branch() {
        let mut app = test_support::test_app(test_support::default_bindings());

        app.execute_command("checkout-project-default-branch")
            .unwrap();

        assert!(
            matches!(app.prompt, PromptState::ConfirmCheckoutDefaultBranch { .. }),
            "expected the checkout confirmation, got {:?}",
            app.prompt
        );
    }

    /// An engine status built from parts, for the web's name chips, reaches the
    /// terminal UI's status line as exactly the sentence it printed before the
    /// parts existed: straight quotes where it always had them, nothing else.
    #[test]
    fn a_status_built_from_parts_prints_byte_for_byte_as_before() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        let update = dux_core::engine::StatusUpdate::info(
            dux_core::engine::checkout_default_branch_message(
                "app",
                "main",
                &dux_core::engine::ProjectBaseAdoption::Moved,
            ),
        );
        assert!(update.segments.is_some(), "the sentence carries its parts");
        app.apply_reaction(dux_core::engine::EventReaction::Status(update));
        assert_eq!(
            app.status.text().as_bytes(),
            b"Checked out \"main\" for project \"app\". New worktrees branch from \"main\" now."
        );
    }

    #[test]
    fn run_loop_uses_raw_input_only_for_unobscured_terminal_targets() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.prompt = PromptState::None;
        app.fullscreen_overlay = FullscreenOverlay::None;

        app.input_target = InputTarget::Agent;
        assert!(app.should_poll_raw_input());

        app.input_target = InputTarget::Terminal;
        assert!(app.should_poll_raw_input());

        app.input_target = InputTarget::None;
        assert!(!app.should_poll_raw_input());

        app.input_target = InputTarget::Agent;
        app.fullscreen_overlay = FullscreenOverlay::StartupLog;
        assert!(!app.should_poll_raw_input());

        app.fullscreen_overlay = FullscreenOverlay::None;
        app.prompt = PromptState::Command {
            input: TextInput::default(),
            selected: 0,
        };
        assert!(!app.should_poll_raw_input());
    }

    #[test]
    fn attention_blink_phase_double_blinks_then_holds() {
        // Blink 1: show then hide.
        assert!(attention_blink_phase(0));
        assert!(attention_blink_phase(199));
        assert!(!attention_blink_phase(200));
        assert!(!attention_blink_phase(399));
        // Blink 2: show then hide.
        assert!(attention_blink_phase(400));
        assert!(!attention_blink_phase(600));
        assert!(!attention_blink_phase(799));
        // Hold: steady visibility until the cycle restarts. No separator hide
        // at the end (it would read as a third blink).
        assert!(attention_blink_phase(800));
        assert!(attention_blink_phase(1300));
        assert!(attention_blink_phase(1800));
        assert!(attention_blink_phase(1999));
        // The next cycle starts with its first hide at the same offset, so
        // exactly two hides happen per cycle.
        assert!(attention_blink_phase(2000));
        assert!(!attention_blink_phase(2000 + 250));
        assert!(attention_blink_phase(2000 + 450));
        assert!(!attention_blink_phase(2000 + 650));
    }

    fn test_session(id: &str, project_id: &str, created_offset: i64) -> AgentSession {
        let now = Utc::now() + chrono::Duration::seconds(created_offset);
        AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: ProviderKind::from_str("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: project_id.to_string(),
                    project_path: Some(format!("/tmp/{project_id}")),
                    source_branch: "main".to_string(),
                    branch_name: id.to_string(),
                    initial_branch: id.to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: format!("/tmp/worktrees/{id}"),
                },
            ),
        }
    }

    fn test_standalone_session(id: &str, folder: &str) -> AgentSession {
        let mut session = test_session(id, "p1", 0);
        session.title = Some(format!("{id}-title"));
        session.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(folder.to_string()),
        );
        session
    }

    /// The info panel says what this agent is and where it runs, and says
    /// nothing about branches: it has none, and a row reading "Current:" with
    /// an empty value is worse than no row.
    #[test]
    fn agent_info_lines_for_a_standalone_agent_name_the_folder_and_no_branches() {
        let s = test_standalone_session("sa1", "/home/someone/notes");
        let lines = agent_info_lines(&s, None, &[], WorkingCopy::Present);
        let text = lines
            .iter()
            .map(|(l, _)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            text.contains("Standalone agent"),
            "the panel must say what kind of agent this is, got:\n{text}"
        );
        assert!(
            text.contains("Folder:"),
            "and name the folder it runs in, got:\n{text}"
        );
        assert!(
            text.contains("notes"),
            "with the folder's actual path, got:\n{text}"
        );
        for absent in ["Current:", "Original:", "Forked from:", "Worktree:"] {
            assert!(
                !text.contains(absent),
                "{absent} must be absent, not blank, got:\n{text}"
            );
        }
    }

    /// The info panel is where a user goes to ask what is wrong with an agent,
    /// so it says the directory is gone rather than showing a worktree path that
    /// leads nowhere. Warning-toned, like the drift line, and the browser's
    /// dialog carries the same words.
    #[test]
    fn agent_info_lines_flag_a_directory_that_is_gone() {
        let managed = test_session("s1", "p1", 0);
        let lines = agent_info_lines(&managed, None, &[], WorkingCopy::Missing);
        let flagged = lines
            .iter()
            .find(|(_, tone)| *tone == AgentInfoTone::Warning)
            .expect("a warning line");
        assert_eq!(
            flagged.0,
            dux_core::working_copy::MISSING_WORKING_COPY_INFO_LINE
        );
        assert!(flagged.0.contains("Recreate it"), "{}", flagged.0);

        assert!(
            !agent_info_lines(&managed, None, &[], WorkingCopy::Present)
                .iter()
                .any(|(text, _)| text == dux_core::working_copy::MISSING_WORKING_COPY_INFO_LINE),
            "and nothing is flagged while the copy is there"
        );

        // dux never puts a standalone agent's folder back, so its line names a
        // different remedy.
        let standalone = test_standalone_session("sa1", "/home/someone/notes");
        let lines = agent_info_lines(&standalone, None, &[], WorkingCopy::Missing);
        assert!(
            lines
                .iter()
                .any(|(text, _)| text == dux_core::working_copy::MISSING_FOLDER_INFO_LINE),
            "{lines:?}"
        );
    }

    #[test]
    fn agent_info_lines_include_lineage_and_drift() {
        let mut s = test_session("s1", "p1", 0);
        s.title = Some("server-mode".into());
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "agent-tabs".into();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "server-mode".into();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .source_branch = "main".into();

        let lines = agent_info_lines(&s, None, &[], WorkingCopy::Present);
        assert!(lines.iter().any(|(l, _)| l.contains("agent-tabs"))); // current branch
        assert!(lines.iter().any(|(l, _)| l.contains("server-mode"))); // original
        assert!(lines.iter().any(|(l, _)| l.contains("main"))); // forked from
        // The drift note is present AND tagged Warning (structured tone, not
        // substring-matched by the renderer).
        let drift = lines
            .iter()
            .find(|(l, _)| l.to_lowercase().contains("changed since creation"))
            .expect("drift line present");
        assert_eq!(drift.1, AgentInfoTone::Warning);
        assert!(
            lines
                .iter()
                .filter(|(l, _)| !l.to_lowercase().contains("changed since creation"))
                .all(|(_, tone)| *tone == AgentInfoTone::Neutral)
        );
    }

    #[test]
    fn agent_info_lines_omit_drift_line_when_no_drift() {
        let mut s = test_session("s1", "p1", 0);
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "main".into();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "main".into();
        let lines = agent_info_lines(&s, None, &[], WorkingCopy::Present);
        // Both checks below are shaped so they would pass on an EMPTY list, so
        // pin that there is something to check first. Without this the test
        // passes while reporting nothing at all.
        assert!(
            !lines.is_empty(),
            "there must be lines to inspect, or the checks below prove nothing"
        );
        assert!(
            !lines
                .iter()
                .any(|(l, _)| l.to_lowercase().contains("changed since creation"))
        );
        assert!(
            lines
                .iter()
                .all(|(_, tone)| *tone == AgentInfoTone::Neutral)
        );
    }

    #[test]
    fn agent_info_lines_omit_drift_line_when_initial_empty() {
        let mut s = test_session("s1", "p1", 0);
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "main".into();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = String::new();
        let lines = agent_info_lines(&s, None, &[], WorkingCopy::Present);
        assert!(
            !lines
                .iter()
                .any(|(l, _)| l.to_lowercase().contains("changed since creation")),
            "an empty initial_branch must not produce a phantom drift line"
        );
    }

    /// A branch the record does not hold reads "Unknown", as the browser's
    /// panel says, rather than a label with nothing after it.
    #[test]
    fn agent_info_lines_say_unknown_for_a_branch_that_was_never_recorded() {
        let mut s = test_session("s1", "p1", 0);
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = String::new();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .source_branch = String::new();
        let lines = agent_info_lines(&s, None, &[], WorkingCopy::Present);
        assert!(
            lines.iter().any(|(l, _)| l == "Original:     Unknown"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|(l, _)| l == "Forked from:  Unknown"),
            "{lines:?}"
        );
    }

    #[test]
    fn agent_info_lines_list_every_pull_request_and_name_the_attached_ones() {
        let s = test_session("s1", "p1", 0);
        let found = crate::model::AgentPr::found(
            &crate::model::PrInfo {
                number: 42,
                state: crate::model::PrState::Open,
                title: "Fix the frobnicator".to_string(),
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                url: "https://github.com/o/r/pull/42".to_string(),
                ..Default::default()
            },
            chrono::Utc::now(),
        );
        let mut attached = crate::model::AgentPr::found(
            &crate::model::PrInfo {
                number: 77,
                state: crate::model::PrState::Draft,
                title: "Allow the preview host".to_string(),
                host: "github.com".to_string(),
                owner_repo: "acme/infra".to_string(),
                url: "https://github.com/acme/infra/pull/77".to_string(),
                ..Default::default()
            },
            chrono::Utc::now(),
        );
        attached.found = false;
        attached.attached = true;
        let pr_lines = |lines: Vec<(String, AgentInfoTone)>| -> Vec<(String, AgentInfoTone)> {
            lines
                .into_iter()
                .skip_while(|(l, _)| !l.starts_with("Pull request"))
                .collect()
        };

        // No pull request: no line at all.
        let none = agent_info_lines(&s, None, &[], WorkingCopy::Present);
        assert_eq!(pr_lines(none), Vec::new());

        // One found: number, lowercase state, title, no attachment marker.
        let one = pr_lines(agent_info_lines(
            &s,
            None,
            &[("#42".to_string(), &found)],
            WorkingCopy::Present,
        ));
        assert_eq!(
            one,
            vec![(
                "Pull request: #42 (open) Fix the frobnicator".to_string(),
                AgentInfoTone::Neutral
            )]
        );

        // Several: one line each in the order given, under one plural label,
        // and an attached one says so. This is the only place the terminal UI
        // says a pull request was attached, so the marker is load-bearing.
        let both = pr_lines(agent_info_lines(
            &s,
            None,
            &[
                ("#42".to_string(), &found),
                ("acme/infra#77".to_string(), &attached),
            ],
            WorkingCopy::Present,
        ));
        assert_eq!(
            both,
            vec![
                ("Pull requests:".to_string(), AgentInfoTone::Neutral),
                (
                    "              #42 (open) Fix the frobnicator".to_string(),
                    AgentInfoTone::Neutral
                ),
                (
                    "              acme/infra#77 (draft) Allow the preview host (manually attached)"
                        .to_string(),
                    AgentInfoTone::Neutral
                ),
            ]
        );
    }

    #[test]
    fn agent_info_provider_line_notes_a_divergent_project_default() {
        let s = test_session("s1", "p1", 0); // provider "codex"
        // Matching default: plain provider line, no annotation.
        let same = agent_info_lines(
            &s,
            Some(ProviderKind::from_str("codex")),
            &[],
            WorkingCopy::Present,
        );
        let provider_same = same
            .iter()
            .find(|(l, _)| l.starts_with("Provider:"))
            .expect("provider line");
        assert!(!provider_same.0.contains("project default"));

        // Divergent default: the line spells out the project default too.
        let diff = agent_info_lines(
            &s,
            Some(ProviderKind::from_str("claude")),
            &[],
            WorkingCopy::Present,
        );
        let provider_diff = diff
            .iter()
            .find(|(l, _)| l.starts_with("Provider:"))
            .expect("provider line");
        assert!(provider_diff.0.contains("codex"));
        assert!(provider_diff.0.contains("project default: claude"));
    }

    #[test]
    fn preflight_binds_loopback_and_reports_actual_port() {
        // Port 0 lets the OS pick a free port; the display URL must reflect the
        // ACTUAL bound port (via local_addr), not the configured ":0". With no
        // Tailscale address, LOCAL MODE binds loopback only.
        let (listeners, urls, warnings) =
            preflight_server_listeners(0, None).expect("loopback bind should succeed");
        assert!(warnings.is_empty(), "no tailscale leg → no warnings");
        assert_eq!(urls.len(), listeners.len());

        let bound = listeners[0]
            .local_addr()
            .expect("listener has a local addr");
        assert_eq!(bound.ip(), std::net::Ipv4Addr::LOCALHOST, "IPv4 first");
        assert_ne!(bound.port(), 0, "OS must have assigned a real port");
        assert_eq!(urls[0], format!("http://{bound}"));
        assert!(
            !urls[0].ends_with(":0"),
            "URL must not show the placeholder port"
        );
        // The IPv6 loopback, where this machine has IPv6, on the port the
        // kernel picked for the first leg.
        if let Some(v6) = listeners.get(1) {
            let v6 = v6.local_addr().expect("listener has a local addr");
            assert_eq!(v6.ip(), std::net::Ipv6Addr::LOCALHOST);
            assert_eq!(v6.port(), bound.port());
            assert_eq!(urls[1], format!("http://[::1]:{}", bound.port()));
        }
        assert!(listeners.len() <= 2, "no tailscale → loopback only");
    }

    #[test]
    fn preflight_is_local_only_and_never_reads_bind_host() {
        // STRUCTURAL: the flip pre-flight takes a port + optional Tailscale IP,
        // never the configurable [server] host, so it can only ever bind loopback
        // (and Tailscale). Even with a public host configured, the flip path is
        // unaffected because it does not consult that field at all; this test
        // documents the local-only guarantee by exercising the only inputs the
        // flip can take.
        let (listeners, _urls, _warnings) =
            preflight_server_listeners(0, None).expect("loopback-only pre-flight succeeds");
        assert!(
            listeners
                .iter()
                .all(|l| l.local_addr().expect("addr").ip().is_loopback()),
            "the flip must bind loopback only when no tailscale address is present"
        );
    }

    #[test]
    fn preflight_reports_port_already_in_use() {
        // Hold a loopback port, then ask the pre-flight to bind the same one. The
        // loopback leg is REQUIRED, so the pre-flight FAILS (the flip is refused).
        let held = std::net::TcpListener::bind("127.0.0.1:0").expect("hold a port");
        let addr = held.local_addr().expect("held addr");

        let err = preflight_server_listeners(addr.port(), None)
            .expect_err("binding an in-use loopback port must fail pre-flight");
        let text = format!("{err:#}");
        assert!(
            text.contains("could not start the web server") && text.contains(&addr.to_string()),
            "collision error should name the address: {text}"
        );
    }

    /// A port P held on `[::1]`, and 127.0.0.1:P held too for a staged IPv4
    /// pick to hand out, so the IPv6 loopback clashes on a port dux picked.
    struct ClashOnIpv6 {
        _ipv6: std::net::TcpListener,
        ipv4: std::net::TcpListener,
        port: u16,
    }

    impl ClashOnIpv6 {
        /// The kernel's IPv4 pick landing on P. A duplicate of the listener
        /// held from staging, never a fresh bind: P is free on IPv4 to every
        /// other test in the process, and one that bound 127.0.0.1:0 in between
        /// could be given it.
        fn pick(&self) -> std::io::Result<std::net::TcpListener> {
            self.ipv4.try_clone()
        }
    }

    /// `None` when this machine has no IPv6 or 127.0.0.1:P is not free.
    fn a_pick_that_clashes_on_ipv6() -> Option<ClashOnIpv6> {
        let ipv6 = match std::net::TcpListener::bind("[::1]:0") {
            Ok(held) => held,
            Err(err) if dux_core::config::ipv6_unavailable(&err) => return None,
            Err(err) => panic!("hold [::1]: {err}"),
        };
        let port = ipv6.local_addr().expect("held addr").port();
        let ipv4 = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).ok()?;
        Some(ClashOnIpv6 {
            _ipv6: ipv6,
            ipv4,
            port,
        })
    }

    #[test]
    fn preflight_on_port_zero_picks_again_when_its_pick_is_taken_on_ipv6() {
        let Some(staged) = a_pick_that_clashes_on_ipv6() else {
            return;
        };
        let clash = staged.port;
        let mut picks = 0;
        let (listeners, urls, _) =
            bind_preflight_addrs_with(&dux_core::config::local_addrs(0, None), |addr| {
                if addr.port() == 0 {
                    picks += 1;
                    if picks == 1 {
                        return staged.pick();
                    }
                }
                std::net::TcpListener::bind(addr)
            })
            .expect("a clash on a picked port must pick again, not refuse");

        assert_eq!(picks, 2, "the whole pick starts over once");
        let ports: Vec<u16> = listeners
            .iter()
            .map(|l| l.local_addr().expect("addr").port())
            .collect();
        assert_eq!(listeners.len(), 2, "{urls:?}");
        assert_ne!(ports[0], clash);
        assert_eq!(ports[0], ports[1], "both loopbacks on the new pick");
    }

    #[test]
    fn preflight_on_port_zero_stops_picking_after_a_bounded_number_of_clashes() {
        let Some(staged) = a_pick_that_clashes_on_ipv6() else {
            return;
        };
        let clash = staged.port;
        let mut picks = 0;
        let err = bind_preflight_addrs_with(&dux_core::config::local_addrs(0, None), |addr| {
            if addr.port() == 0 {
                picks += 1;
                return staged.pick();
            }
            std::net::TcpListener::bind(addr)
        })
        .expect_err("a clash on every pick ends in the ordinary refusal");

        assert_eq!(picks, PREFLIGHT_PORT_PICKS);
        let text = format!("{err:#}");
        assert!(
            text.contains(&format!("listening on [::1]:{clash}?")),
            "{text}"
        );
    }

    #[test]
    fn preflight_refuses_a_taken_ipv6_loopback_and_names_it() {
        let held = match std::net::TcpListener::bind("[::1]:0") {
            Ok(held) => held,
            Err(err) if dux_core::config::ipv6_unavailable(&err) => return,
            Err(err) => panic!("hold [::1]: {err}"),
        };
        let port = held.local_addr().expect("held addr").port();

        let err = bind_preflight_addrs(&[dux_core::config::PlanAddr::ipv6_loopback(port)])
            .expect_err("a program on [::1] must stop the start");
        let text = format!("{err:#}");
        assert!(
            text.contains("could not start the web server")
                && text.contains(&format!("listening on [::1]:{port}?")),
            "{text}"
        );
    }

    #[test]
    fn preflight_best_effort_tailscale_bind_failure_degrades_to_loopback() {
        // Reproduce the real-world bug: a third-party process already holds the
        // Tailscale ip:port while loopback:port is free. The "Tailscale" leg is
        // best-effort, so the pre-flight must SUCCEED on loopback only, drop the
        // failed leg, and carry a warning naming the busy address.
        //
        // A SECOND loopback address stands in for the Tailscale IP: 127.0.0.2
        // on Linux, where the whole 127.0.0.0/8 range is loopback, and IPv6
        // loopback on macOS, which configures only 127.0.0.1 of that range.
        // Hold it on port P and leave 127.0.0.1:P free. The plan is built by
        // hand because on macOS the stand-in is the IPv6 loopback leg itself.
        let ts_ip: std::net::IpAddr = if cfg!(target_os = "macos") {
            "::1".parse().unwrap()
        } else {
            "127.0.0.2".parse().unwrap()
        };
        let held = std::net::TcpListener::bind((ts_ip, 0)).expect("hold a second-loopback port");
        let held_addr = held.local_addr().expect("held addr");
        let port = held_addr.port();

        let (listeners, urls, warnings) = bind_preflight_addrs(&[
            dux_core::config::PlanAddr::required((std::net::Ipv4Addr::LOCALHOST, port).into()),
            dux_core::config::PlanAddr::best_effort(held_addr),
        ])
        .expect("a busy Tailscale leg must NOT fail the pre-flight");

        // Only the required loopback leg bound; the best-effort Tailscale leg was
        // dropped. Every bound listener is genuine loopback → host-only.
        assert_eq!(listeners.len(), 1, "the best-effort leg must be dropped");
        assert_eq!(urls.len(), 1, "only the bound listener gets a URL");
        let bound = listeners[0].local_addr().expect("bound addr");
        assert_eq!(bound.ip(), std::net::Ipv4Addr::LOCALHOST);
        assert!(
            urls.iter().all(|u| u.contains("127.0.0.1")),
            "the URL list must exclude the failed Tailscale address: {urls:?}"
        );
        // The warning names the busy address in exactly the words `dux server`
        // prints for the same failure, so the flip's log and `dux server`'s match.
        assert_eq!(warnings.len(), 1, "exactly one bind warning: {warnings:?}");
        assert!(
            warnings[0].starts_with(&format!(
                "could not bind the Tailscale address {held_addr}: "
            )),
            "the warning must name the busy Tailscale address: {}",
            warnings[0]
        );
        assert!(
            warnings[0].ends_with(
                "Something else is already listening there, so dux is serving on the \
                 remaining address(es) only. Stop that process or change [server].port to \
                 also serve on Tailscale."
            ),
            "the warning must be dux server's wording: {}",
            warnings[0]
        );
    }

    #[test]
    fn pick_project_filter_matches_by_name_and_path() {
        let entry = |id: &str, name: &str, path: &str| ProjectChooserEntry {
            id: id.to_string(),
            name: name.to_string(),
            path: path.to_string(),
            shown_folder: path.to_string(),
            agent_count: 0,
            path_missing: false,
            base_branch: None,
            orphaned: false,
            shortcut: None,
        };
        let entries = vec![
            entry("a", "alpha", "/home/me/alpha"),
            entry("b", "beta", "/home/me/work/beta"),
            entry("c", "gamma", "/srv/gamma"),
        ];
        let vis = |query: &str| {
            let mut list = SearchableList::new();
            list.filter = TextInput::with_text(query.to_string());
            list.visible_indices(&entries, pick_project_matches)
        };
        // Empty filter matches everything in order.
        assert_eq!(vis(""), vec![0, 1, 2]);
        // Name match, case-insensitive.
        assert_eq!(vis("BETA"), vec![1]);
        // Path match (segment not in any name).
        assert_eq!(vis("work"), vec![1]);
        // No match.
        assert_eq!(vis("zzz"), Vec::<usize>::new());
    }

    #[test]
    fn searchable_list_clamps_and_toggles() {
        let mut list = SearchableList::new();
        assert!(!list.is_filtering());
        list.begin_search();
        assert!(list.searching && list.is_filtering());
        // move_down is bounded by the visible length; move_up saturates at 0.
        list.selected = 0;
        list.move_down(2);
        assert_eq!(list.selected, 1);
        list.move_down(2); // already at the last visible row
        assert_eq!(list.selected, 1);
        list.move_up();
        list.move_up();
        assert_eq!(list.selected, 0);
        // Shrinking the visible set clamps the selection back into range.
        list.selected = 5;
        list.clamp_selected(3);
        assert_eq!(list.selected, 2);
        list.clamp_selected(0);
        assert_eq!(list.selected, 0);
        // Leaving search is one step: the mode goes off and the query goes
        // with it, so the next close key belongs to the modal.
        assert!(list.exit_search_clearing_filter());
        assert!(!list.searching);
        assert!(list.filter.is_empty());
        assert_eq!(list.selected, 0);
        assert!(
            !list.exit_search_clearing_filter(),
            "an idle, empty search row has nothing to leave"
        );
    }

    /// The list built from agents alone, with none of their own terminals running.
    fn agent_rows(
        sessions: &[AgentSession],
        tail: InactiveTail,
        mode: AgentSortMode,
        is_hot: &dyn Fn(usize) -> bool,
        is_visible: &dyn Fn(usize) -> bool,
    ) -> Vec<LeftItem> {
        build_left_items(
            sessions,
            &[],
            tail,
            mode,
            &dux_core::flat_list::AgentRowFacts {
                is_hot,
                is_visible,
                has_running_terminal: &|_| false,
            },
            &|_| true,
            &|_| dux_core::agent_search::AgentMatch::Direct,
        )
        .0
    }

    #[test]
    fn build_left_items_flat_splits_active_and_inactive() {
        let mut active = test_session("active-1", "p", 0);
        active.status = SessionStatus::Active;
        // test_session defaults to Detached, i.e. inactive.
        let inactive = test_session("gone-1", "p", 0);
        let sessions = vec![active, inactive];

        // Collapsed (default): the active row, then a single Inactive toggle; the
        // inactive session is hidden.
        assert_eq!(
            agent_rows(
                &sessions,
                InactiveTail::Collapsed,
                AgentSortMode::Active,
                &|_| false,
                &|_| { true }
            ),
            vec![LeftItem::Session(0), LeftItem::InactiveToggle],
        );

        // Expanded: the inactive session follows the toggle.
        assert_eq!(
            agent_rows(
                &sessions,
                InactiveTail::Expanded,
                AgentSortMode::Active,
                &|_| false,
                &|_| { true }
            ),
            vec![
                LeftItem::Session(0),
                LeftItem::InactiveToggle,
                LeftItem::Session(1),
            ],
        );
    }

    #[test]
    fn build_left_items_flat_has_no_toggle_without_inactive() {
        let mut a = test_session("a", "p", 0);
        a.status = SessionStatus::Active;
        let mut b = test_session("b", "other", 0);
        b.status = SessionStatus::Active;
        let items = agent_rows(
            &[a, b],
            InactiveTail::Collapsed,
            AgentSortMode::Active,
            &|_| false,
            &|_| true,
        );
        assert_eq!(items, vec![LeftItem::Session(0), LeftItem::Session(1)]);
        assert!(!items.contains(&LeftItem::InactiveToggle));
    }

    #[test]
    fn build_left_items_flat_orphan_sessions_are_plain_rows() {
        // A session whose project record is gone is a normal Session row (the
        // renderer marks it inline); there is no separate orphan header, and no
        // project grouping interleaves the list.
        let mut real = test_session("real", "p", 0);
        real.status = SessionStatus::Active;
        let mut ghost = test_session("ghost", "gone-project", 0);
        ghost.status = SessionStatus::Active;
        assert_eq!(
            agent_rows(
                &[real, ghost],
                InactiveTail::Collapsed,
                AgentSortMode::Active,
                &|_| false,
                &|_| true
            ),
            vec![LeftItem::Session(0), LeftItem::Session(1)],
        );
    }

    #[test]
    fn build_left_items_active_mode_floats_hot_and_orders_inactive_by_updated() {
        // Three active agents (indices 0,1,2) and two inactive (3,4). Only index 2
        // is hot. Active mode floats it above the non-hot actives while keeping
        // their incoming order; the inactive tail sorts most-recently-updated.
        let t0 = Utc::now();
        let mk = |id: &str, status: SessionStatus, updated_offset: i64| {
            let mut s = test_session(id, "p", 0);
            s.status = status;
            s.updated_at = t0 + chrono::Duration::seconds(updated_offset);
            s
        };
        let sessions = vec![
            mk("a0", SessionStatus::Active, 0),
            mk("a1", SessionStatus::Active, 0),
            mk("a2", SessionStatus::Active, 0),
            mk("i3", SessionStatus::Detached, 10), // older
            mk("i4", SessionStatus::Exited, 20),   // newer
        ];
        let hot = |i: usize| i == 2;
        let items = agent_rows(
            &sessions,
            InactiveTail::Expanded,
            AgentSortMode::Active,
            &hot,
            &|_| true,
        );
        assert_eq!(
            items,
            vec![
                LeftItem::Session(2), // hot floats up
                LeftItem::Session(0),
                LeftItem::Session(1),
                LeftItem::InactiveToggle,
                LeftItem::Session(4), // newer updated_at first
                LeftItem::Session(3),
            ],
        );
    }

    #[test]
    fn build_left_items_name_and_name_desc_are_reversed_without_touching_sessions() {
        let mk = |id: &str, name: &str| {
            let mut s = test_session(id, "p", 0);
            s.status = SessionStatus::Active;
            s.workspace
                .as_managed_mut()
                .expect("managed test session")
                .branch_name = name.to_string();
            s.title = None;
            s
        };
        let sessions = vec![mk("s0", "charlie"), mk("s1", "alpha"), mk("s2", "bravo")];

        let asc = agent_rows(
            &sessions,
            InactiveTail::Collapsed,
            AgentSortMode::NameAsc,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            asc,
            vec![
                LeftItem::Session(1), // alpha
                LeftItem::Session(2), // bravo
                LeftItem::Session(0), // charlie
            ],
        );

        let desc = agent_rows(
            &sessions,
            InactiveTail::Collapsed,
            AgentSortMode::NameDesc,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            desc,
            vec![
                LeftItem::Session(0), // charlie
                LeftItem::Session(2), // bravo
                LeftItem::Session(1), // alpha
            ],
        );

        // `sessions` order is untouched: still the incoming order.
        assert_eq!(
            sessions[0].branch_name().expect("managed test session"),
            "charlie"
        );
        assert_eq!(
            sessions[1].branch_name().expect("managed test session"),
            "alpha"
        );
        assert_eq!(
            sessions[2].branch_name().expect("managed test session"),
            "bravo"
        );
    }

    #[test]
    fn build_left_items_manual_renders_verbatim_incoming_order() {
        // A web-set "manual" mode displays engine.sessions verbatim (the TUI shows
        // it but never offers it).
        let mk = |id: &str, name: &str| {
            let mut s = test_session(id, "p", 0);
            s.status = SessionStatus::Active;
            s.workspace
                .as_managed_mut()
                .expect("managed test session")
                .branch_name = name.to_string();
            s
        };
        let sessions = vec![mk("s0", "charlie"), mk("s1", "alpha"), mk("s2", "bravo")];
        let items = agent_rows(
            &sessions,
            InactiveTail::Collapsed,
            AgentSortMode::Manual,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            items,
            vec![
                LeftItem::Session(0),
                LeftItem::Session(1),
                LeftItem::Session(2),
            ],
        );
    }

    #[test]
    fn build_left_items_nameasc_sorts_active_but_leaves_inactive_verbatim() {
        // The ACTIVE bucket sorts by name; the inactive tail stays in incoming
        // order (matching the web, which never sorts its dormant tail).
        let mk = |id: &str, name: &str, status: SessionStatus| {
            let mut s = test_session(id, "p", 0);
            s.status = status;
            s.workspace
                .as_managed_mut()
                .expect("managed test session")
                .branch_name = name.to_string();
            s.title = None;
            s
        };
        let sessions = vec![
            mk("a0", "charlie", SessionStatus::Active),
            mk("a1", "alpha", SessionStatus::Active),
            mk("i2", "zeta", SessionStatus::Detached),
            mk("i3", "aardvark", SessionStatus::Detached),
        ];
        let items = agent_rows(
            &sessions,
            InactiveTail::Expanded,
            AgentSortMode::NameAsc,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            items,
            vec![
                LeftItem::Session(1), // alpha (active, name-sorted)
                LeftItem::Session(0), // charlie
                LeftItem::InactiveToggle,
                LeftItem::Session(2), // zeta   (inactive, verbatim, NOT sorted)
                LeftItem::Session(3), // aardvark
            ],
            "active bucket name-sorted, inactive tail left in incoming order",
        );
    }

    #[test]
    fn build_left_items_active_mode_orders_inactive_tail_by_recency() {
        // Under Active mode (the ONLY mode that sorts the tail) the inactive
        // bucket orders most-recently-updated first, regardless of incoming order.
        let t0 = Utc::now();
        let mk = |id: &str, status: SessionStatus, off: i64| {
            let mut s = test_session(id, "p", 0);
            s.status = status;
            s.updated_at = t0 + chrono::Duration::seconds(off);
            s
        };
        let sessions = vec![
            mk("a0", SessionStatus::Active, 0),
            mk("i1", SessionStatus::Detached, 5),  // older
            mk("i2", SessionStatus::Detached, 50), // newer
        ];
        let items = agent_rows(
            &sessions,
            InactiveTail::Expanded,
            AgentSortMode::Active,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            items,
            vec![
                LeftItem::Session(0),
                LeftItem::InactiveToggle,
                LeftItem::Session(2), // newer updated_at first
                LeftItem::Session(1),
            ],
        );
    }

    #[test]
    fn build_left_items_updated_and_created_order_active_by_recency() {
        // The active bucket orders most-recent first under both Updated and
        // Created (test_session sets updated_at == created_at == now + offset).
        let mk = |id: &str, off: i64| {
            let mut s = test_session(id, "p", off);
            s.status = SessionStatus::Active;
            s
        };
        let sessions = vec![mk("s0", 0), mk("s1", 100), mk("s2", 50)];

        let updated = agent_rows(
            &sessions,
            InactiveTail::Collapsed,
            AgentSortMode::Updated,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            updated,
            vec![
                LeftItem::Session(1), // newest
                LeftItem::Session(2),
                LeftItem::Session(0), // oldest
            ],
            "Updated must order the active bucket newest-first",
        );

        let created = agent_rows(
            &sessions,
            InactiveTail::Collapsed,
            AgentSortMode::Created,
            &|_| false,
            &|_| true,
        );
        assert_eq!(
            created,
            vec![
                LeftItem::Session(1),
                LeftItem::Session(2),
                LeftItem::Session(0),
            ],
            "Created must order the active bucket newest-first",
        );
    }

    #[test]
    fn build_left_items_tie_stability_keeps_incoming_order() {
        // Two active agents with identical updated_at/created_at AND identical
        // names must keep incoming order under every comparator mode (the sorts
        // are stable), so a tie never reshuffles the list.
        let t = Utc::now();
        let mk = |id: &str| {
            let mut s = test_session(id, "p", 0);
            s.status = SessionStatus::Active;
            s.workspace
                .as_managed_mut()
                .expect("managed test session")
                .branch_name = "same".to_string();
            s.title = None;
            s.updated_at = t;
            s.created_at = t;
            s
        };
        let sessions = vec![mk("s0"), mk("s1")];
        for mode in [
            AgentSortMode::Updated,
            AgentSortMode::Created,
            AgentSortMode::NameAsc,
            AgentSortMode::NameDesc,
        ] {
            let items = agent_rows(
                &sessions,
                InactiveTail::Collapsed,
                mode,
                &|_| false,
                &|_| true,
            );
            assert_eq!(
                items,
                vec![LeftItem::Session(0), LeftItem::Session(1)],
                "ties must preserve incoming order under {mode:?}",
            );
        }
    }

    #[test]
    fn build_left_items_visibility_predicate_prunes_both_buckets() {
        // A visibility predicate hides one active and one inactive index; the
        // hidden rows must appear in NEITHER bucket, and the Inactive toggle still
        // appears because a visible inactive row remains.
        let mk = |id: &str, status: SessionStatus| {
            let mut s = test_session(id, "p", 0);
            s.status = status;
            s
        };
        let sessions = vec![
            mk("a0", SessionStatus::Active),   // 0: visible active
            mk("a1", SessionStatus::Active),   // 1: hidden active
            mk("i2", SessionStatus::Detached), // 2: visible inactive
            mk("i3", SessionStatus::Detached), // 3: hidden inactive
        ];
        let visible = |i: usize| i == 0 || i == 2;
        let items = agent_rows(
            &sessions,
            InactiveTail::Expanded,
            AgentSortMode::Active,
            &|_| false,
            &visible,
        );
        assert_eq!(
            items,
            vec![
                LeftItem::Session(0),
                LeftItem::InactiveToggle,
                LeftItem::Session(2),
            ],
        );
        assert!(!items.contains(&LeftItem::Session(1)));
        assert!(!items.contains(&LeftItem::Session(3)));
    }

    #[test]
    fn build_left_items_no_toggle_when_every_inactive_is_filtered_out() {
        // The only inactive row is hidden by the predicate, so no Inactive toggle
        // should render even though an inactive session exists in `sessions`.
        let mk = |id: &str, status: SessionStatus| {
            let mut s = test_session(id, "p", 0);
            s.status = status;
            s
        };
        let sessions = vec![
            mk("a0", SessionStatus::Active),
            mk("i1", SessionStatus::Detached),
        ];
        let visible = |i: usize| i == 0;
        let items = agent_rows(
            &sessions,
            InactiveTail::Collapsed,
            AgentSortMode::Active,
            &|_| false,
            &visible,
        );
        assert_eq!(items, vec![LeftItem::Session(0)]);
        assert!(!items.contains(&LeftItem::InactiveToggle));
    }

    /// App with one ACTIVE agent (index 0) and one EXITED "quiet-fox" agent
    /// (index 1), so the Inactive tail auto-collapses (an active agent exists)
    /// and a search can hit either bucket.
    fn quiet_search_app() -> App {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine.sessions[0].status = SessionStatus::Active;
        let mut quiet = app.engine.sessions[0].clone();
        quiet.id = "session-quiet".to_string();
        quiet
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "quiet-fox".to_string();
        quiet
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "quiet-fox".to_string();
        quiet.title = None;
        quiet.status = SessionStatus::Exited;
        app.engine.sessions.push(quiet);
        app.rebuild_left_items();
        app
    }

    /// Search auto-expand is DERIVED: a query hitting a quiet agent shows its
    /// row without mutating the collapse preference, and clearing the query
    /// restores the collapsed tail.
    #[test]
    fn quiet_tail_auto_expands_when_search_hits_an_inactive_agent() {
        let mut app = quiet_search_app();
        assert!(
            app.inactive_tail.collapsed,
            "an active agent auto-collapses the tail"
        );
        assert!(!app.left_items().contains(&LeftItem::Session(1)));

        app.agent_filter = Some(TextInput::with_text("fox".to_string()));
        app.rebuild_left_items();
        assert!(
            app.left_items().contains(&LeftItem::Session(1)),
            "a quiet-hit query must reveal the matching quiet row"
        );
        assert!(
            app.inactive_tail.collapsed,
            "the derivation must not mutate the user's collapse preference"
        );

        app.close_agent_filter();
        assert!(
            !app.left_items().contains(&LeftItem::Session(1)),
            "clearing the query must restore the collapsed tail"
        );
    }

    #[test]
    fn quiet_tail_stays_collapsed_for_a_query_matching_only_active_agents() {
        let mut app = quiet_search_app();
        app.agent_filter = Some(TextInput::with_text("agent-branch".to_string()));
        app.rebuild_left_items();
        // The quiet agent does not match, so it is filtered out entirely: no
        // revealed row and no Inactive toggle (same as the web, whose section
        // hides when no quiet row matches).
        assert!(!app.left_items().contains(&LeftItem::Session(1)));
        assert!(!app.left_items().contains(&LeftItem::InactiveToggle));
    }

    /// The filter finds agents by pull request and repository through the
    /// shared rule, and lists an agent found only through a pull request's
    /// repository after the agents whose own repository matched.
    #[test]
    fn the_filter_finds_pull_requests_and_lists_repository_owners_first() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine.sessions[0].status = SessionStatus::Active;
        let mut second = app.engine.sessions[0].clone();
        second.id = "session-second".to_string();
        second.title = Some("second".to_string());
        app.engine.sessions.push(second);
        app.rebuild_left_items();
        let agents = |app: &App| -> Vec<String> {
            app.left_rows
                .iter()
                .filter_map(|row| match row {
                    LeftRow::Agent(id) => Some(id.clone()),
                    _ => None,
                })
                .collect()
        };
        let usual = agents(&app);
        let (with_pr, owner) = (usual[0].clone(), usual[1].clone());
        let remote = |owner_repo: &str| dux_core::git::GitHubRemote {
            host: "github.com".to_string(),
            owner_repo: owner_repo.to_string(),
        };
        app.engine
            .pr_own_repos
            .insert(with_pr.clone(), remote("acme/web"));
        app.engine
            .pr_own_repos
            .insert(owner.clone(), remote("acme/infra"));
        app.engine.agent_prs.insert(
            with_pr.clone(),
            vec![crate::app::test_support::found_pr(
                "acme/infra",
                4190,
                dux_core::model::PrState::Open,
                "ingress",
            )],
        );

        app.agent_filter = Some(TextInput::with_text("infra".to_string()));
        app.rebuild_left_items();
        assert_eq!(agents(&app), vec![owner.clone(), with_pr.clone()]);

        app.agent_filter = Some(TextInput::with_text("#419".to_string()));
        app.rebuild_left_items();
        assert_eq!(agents(&app), vec![with_pr.clone()]);

        app.agent_filter = Some(TextInput::with_text(
            "https://github.com/acme/infra/pull/4190/files".to_string(),
        ));
        app.rebuild_left_items();
        assert_eq!(agents(&app), vec![with_pr]);
    }

    /// The filter finds an agent by the repository read from its checkout's
    /// `origin` when no pull-request sync has read one, as with the GitHub
    /// integration off.
    #[test]
    fn the_filter_finds_an_agent_by_the_repository_its_checkout_names() {
        let mut app =
            crate::app::test_support::test_app(crate::app::test_support::default_bindings());
        app.engine.sessions[0].status = SessionStatus::Active;
        let id = app.engine.sessions[0].id.clone();
        app.engine.checkout_repos.insert(
            id.clone(),
            dux_core::git::GitHubRemote {
                host: "forge.example".to_string(),
                owner_repo: "acme/infra".to_string(),
            },
        );

        app.agent_filter = Some(TextInput::with_text("acme/infra".to_string()));
        app.rebuild_left_items();

        let found: Vec<&String> = app
            .left_rows
            .iter()
            .filter_map(|row| match row {
                LeftRow::Agent(id) => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(found, vec![&id]);
    }

    /// Collapsing the tail WHILE a matching query holds it open is an explicit
    /// act that wins for that query; a changed query expires the dismissal.
    #[test]
    fn collapsing_a_search_expanded_tail_wins_until_the_query_changes() {
        let mut app = quiet_search_app();
        app.agent_filter = Some(TextInput::with_text("fox".to_string()));
        app.rebuild_left_items();
        assert!(app.left_items().contains(&LeftItem::Session(1)));

        app.toggle_collapse_selected_project();
        assert!(
            !app.left_items().contains(&LeftItem::Session(1)),
            "a manual collapse must win over the search derivation"
        );
        app.rebuild_left_items();
        assert!(
            !app.left_items().contains(&LeftItem::Session(1)),
            "the dismissal must hold across rebuilds under the same query"
        );

        // A different query that still hits the quiet agent: the dismissal was
        // scoped to the old query, so the tail derives open again.
        app.agent_filter = Some(TextInput::with_text("quiet".to_string()));
        app.rebuild_left_items();
        assert!(app.left_items().contains(&LeftItem::Session(1)));
    }

    #[test]
    fn config_only_project_is_synced_to_sqlite_and_preserved() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees");
        std::fs::write(
            &paths.config_path,
            r#"
[defaults]
provider = "codex"

[[projects]]
id = "project-1"
path = "$CODE/dux"
name = "dux"
default_provider = "claude"
leading_branch = "main"
"#,
        )
        .expect("write config");

        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");

        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync projects");

        assert_eq!(config.projects.len(), 1);
        let projects = store.load_projects().expect("load projects");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "project-1");
        assert_eq!(projects[0].path, "$CODE/dux");
        assert_eq!(projects[0].name.as_deref(), Some("dux"));
        assert_eq!(projects[0].default_provider.as_deref(), Some("claude"));
        assert_eq!(projects[0].leading_branch.as_deref(), Some("main"));

        let saved = std::fs::read_to_string(&paths.config_path).expect("read config");
        assert!(saved.contains("[[projects]]"));
        assert!(saved.contains("project-1"));
        assert!(!saved.contains("leading_branch"));
    }

    #[test]
    fn sqlite_only_project_is_written_to_config() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        std::fs::write(&paths.config_path, "[defaults]\nprovider = \"codex\"\n").expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "project-db".to_string(),
                path: root.join("repo").to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: Some("codex".to_string()),
                leading_branch: Some("main".to_string()),
                auto_reopen_agents: None,
                startup_command: Some("npm install".to_string()),
                env: BTreeMap::default(),
            })
            .expect("seed project");

        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync projects");

        assert_eq!(config.projects.len(), 1);
        let saved = std::fs::read_to_string(&paths.config_path).expect("read config");
        assert!(saved.contains("id = \"project-db\""));
        assert!(saved.contains("startup_command = \"npm install\""));
        assert!(!saved.contains("leading_branch"));
    }

    #[test]
    fn config_project_backfills_missing_sqlite_optional_fields() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        std::fs::write(
            &paths.config_path,
            format!(
                "[defaults]\nprovider = \"codex\"\n\n[[projects]]\nid = \"project-1\"\npath = \"{}\"\nname = \"repo\"\nleading_branch = \"main\"\n",
                repo.display()
            ),
        )
        .expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "project-1".to_string(),
                path: repo.to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("seed project");

        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync projects");

        let projects = store.load_projects().expect("load projects");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].leading_branch.as_deref(), Some("main"));
        let saved = std::fs::read_to_string(&paths.config_path).expect("read config");
        assert!(!saved.contains("leading_branch"));
    }

    #[test]
    fn derived_project_leading_branch_is_persisted_to_sqlite_only() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        dux_core::test_git::fixture_git()
            .args(["init", "-b", "main"])
            .arg(&repo)
            .output()
            .expect("git init");
        std::fs::write(
            &paths.config_path,
            format!(
                "[defaults]\nprovider = \"codex\"\n\n[[projects]]\nid = \"project-1\"\npath = \"{}\"\nname = \"repo\"\n",
                repo.display()
            ),
        )
        .expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "project-1".to_string(),
                path: repo.to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("seed project");

        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync projects");
        let projects = load_projects(
            &store.load_projects().expect("load projects"),
            &store
                .load_project_created_ats()
                .expect("load project created_ats"),
            &config,
        );
        assert_eq!(projects[0].leading_branch.as_deref(), Some("main"));

        persist_runtime_projects_to_config_and_store(&projects, &mut config, &paths, &store)
            .expect("persist derived projects");

        let saved = std::fs::read_to_string(&paths.config_path).expect("read config");
        assert!(!saved.contains("leading_branch"));
        let stored = store.load_projects().expect("reload projects");
        assert_eq!(stored[0].leading_branch.as_deref(), Some("main"));
    }

    /// The project sync that writes config.toml on startup and reload only
    /// writes the projects: a `dux config set` that landed after the file was
    /// read is not overwritten.
    #[test]
    fn the_project_sync_never_undoes_a_concurrent_set() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        std::fs::write(&paths.config_path, "[server]\nport = 3890\n").expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "store-only".to_string(),
                path: repo.to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("seed project");
        // `dux config set server.port 4444` from another process.
        let key = dux_core::config_keys::lookup("server.port").unwrap();
        dux_core::config_keys::set_plain(&paths.config_path, &key, "4444").unwrap();

        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync projects");
        let saved = std::fs::read_to_string(&paths.config_path).expect("read config");
        assert!(
            saved.contains("store-only"),
            "the sync wrote its project:\n{saved}"
        );
        assert!(saved.contains("port = 4444"), "the set survives:\n{saved}");
    }

    /// After the startup sync wrote the file (folding in a `set` that landed
    /// after dux read it), the writer's base is what dux wrote, not a re-read
    /// of that file: a later save from memory does not revert the set.
    #[test]
    fn a_set_folded_into_the_sync_write_is_not_reverted_by_a_later_save() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "store-only".to_string(),
                path: repo.to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("seed project");
        let key = dux_core::config_keys::lookup("ui.left_width_pct").unwrap();
        dux_core::config_keys::set_plain(&paths.config_path, &key, "40").unwrap();
        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync");
        // The writer dux builds from that config, and a save from memory.
        let writer =
            dux_core::config_queue::ConfigWriteQueue::with_base(paths.config_path.clone(), &config);
        let mut memory = config.clone();
        memory.ui.copy_on_select = !memory.ui.copy_on_select;
        writer.save_eager(memory).expect("save");
        let saved = std::fs::read_to_string(&paths.config_path).expect("read");
        assert!(
            saved.contains("left_width_pct = 40"),
            "the set survives:\n{saved}"
        );
    }

    /// After the startup sync writes, a value dux corrected at load is still
    /// not a change dux made (so no later save writes the correction over
    /// what the file says), and a key deleted by hand before the sync stays
    /// deleted.
    #[test]
    fn the_sync_write_keeps_corrections_and_hand_deletions_apart() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        std::fs::write(
            &paths.config_path,
            "[ui]\ngithub_probe_interval_secs = 1\nleft_width_pct = 25\n",
        )
        .expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        assert_ne!(
            config.ui.github_probe_interval_secs, 1,
            "corrected in memory"
        );
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "store-only".to_string(),
                path: repo.to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("seed project");
        // Deleted by hand after dux read the file, before the sync wrote.
        let text = std::fs::read_to_string(&paths.config_path).unwrap();
        std::fs::write(
            &paths.config_path,
            text.replace("left_width_pct = 25\n", ""),
        )
        .unwrap();
        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync");
        let writer =
            dux_core::config_queue::ConfigWriteQueue::with_base(paths.config_path.clone(), &config);
        for round in 0..2 {
            let mut memory = config.clone();
            memory.ui.copy_on_select = round == 0;
            writer.save_eager(memory).expect("save");
        }
        let saved = std::fs::read_to_string(&paths.config_path).expect("read");
        assert!(
            saved.contains("github_probe_interval_secs = 1\n"),
            "the file keeps what the user wrote:\n{saved}"
        );
        assert!(
            !saved.contains("left_width_pct"),
            "the deletion stays:\n{saved}"
        );
    }

    #[test]
    fn config_project_values_update_sqlite_on_sync() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root: root.clone(),
        };
        paths.ensure_dirs().expect("dirs");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        std::fs::write(
            &paths.config_path,
            format!(
                "[defaults]\nprovider = \"codex\"\n\n[[projects]]\nid = \"project-1\"\npath = \"{}\"\nname = \"repo\"\nstartup_command = \"npm install\"\n",
                repo.display()
            ),
        )
        .expect("config");
        let mut config = ensure_config(&paths).expect("load config");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "project-1".to_string(),
                path: repo.to_string_lossy().to_string(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: Some("pnpm install".to_string()),
                env: BTreeMap::default(),
            })
            .expect("seed project");

        sync_config_projects_with_store(&mut config, &paths, &store).expect("sync projects");

        let projects = store.load_projects().expect("load projects");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].startup_command.as_deref(), Some("npm install"));
    }

    #[test]
    fn build_visual_rows_respects_expansion() {
        let rows = vec![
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
        ];

        // Nothing expanded: 3 visual rows (one per parent).
        let visual = build_visual_rows(&rows, &HashSet::new());
        assert_eq!(visual.len(), 3);

        // Expand PID 100: 3 parents + 2 children = 5 visual rows.
        let mut expanded = HashSet::new();
        expanded.insert(100);
        let visual = build_visual_rows(&rows, &expanded);
        assert_eq!(visual.len(), 5);
        assert!(matches!(visual[0], VisualRow::Parent(0)));
        assert!(matches!(visual[1], VisualRow::Parent(1)));
        assert!(matches!(visual[2], VisualRow::Child(1, 0)));
        assert!(matches!(visual[3], VisualRow::Child(1, 1)));
        assert!(matches!(visual[4], VisualRow::Parent(2)));

        // Expanding a PID that doesn't match any row: no effect.
        let mut expanded = HashSet::new();
        expanded.insert(999);
        let visual = build_visual_rows(&rows, &expanded);
        assert_eq!(visual.len(), 3);
    }

    #[test]
    fn project_worktree_visual_rows_separate_project_checkout() {
        let entries = vec![
            ProjectWorktreeEntry {
                path: PathBuf::from("/repo/managed"),
                branch_name: "feature".to_string(),
                branch: Some("feature".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Dux,
                checkout: None,
                holder: None,
                folder: dux_core::worker::WorktreeFolder::ProjectFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            },
            ProjectWorktreeEntry {
                path: PathBuf::from("/repo/main"),
                branch_name: "main".to_string(),
                branch: Some("main".to_string()),
                made_by: dux_core::worker::WorktreeMaker::Person,
                checkout: Some(dux_core::worker::WorktreeCheckout::ThisProject),
                holder: None,
                folder: dux_core::worker::WorktreeFolder::OutsideDuxFolder,
                made_for_other: None,
                folder_gone: false,
                locked: false,
            },
        ];

        let rows = project_worktree_visual_rows(&entries, Listing::Loaded, None);

        assert!(matches!(
            rows.first(),
            Some(ProjectWorktreeVisualRow::Header("Available Worktrees"))
        ));
        assert!(
            rows.iter()
                .any(|row| matches!(row, ProjectWorktreeVisualRow::Header("Project Checkout")))
        );
        assert_eq!(selectable_project_worktree_indices(&entries), vec![0]);
    }

    /// With nothing selectable and nothing an agent holds, the empty state
    /// promises no section: the picker draws only the project checkout below.
    #[test]
    fn the_empty_worktree_list_promises_no_section_it_does_not_draw() {
        let entries = vec![ProjectWorktreeEntry {
            path: PathBuf::from("/repo/main"),
            branch_name: "main".to_string(),
            branch: Some("main".to_string()),
            made_by: dux_core::worker::WorktreeMaker::Person,
            checkout: Some(dux_core::worker::WorktreeCheckout::ThisProject),
            holder: None,
            folder: dux_core::worker::WorktreeFolder::OutsideDuxFolder,
            made_for_other: None,
            folder_gone: false,
            locked: false,
        }];

        let rows = project_worktree_visual_rows(&entries, Listing::Loaded, None);

        assert!(
            rows.iter()
                .any(|row| matches!(row, ProjectWorktreeVisualRow::Header("Project Checkout"))),
            "{rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|row| matches!(row, ProjectWorktreeVisualRow::Header("Already Has Agent"))),
            "no agent-held section is drawn: {rows:?}"
        );
        let empty = rows
            .iter()
            .find_map(|row| match row {
                ProjectWorktreeVisualRow::Empty(text) => Some(text.as_str()),
                _ => None,
            })
            .expect("the empty row");
        assert_eq!(empty, "No available worktrees.");
    }

    /// When agent-held worktrees are drawn below, the empty state says where
    /// they are.
    #[test]
    fn the_empty_worktree_list_points_at_the_agent_held_section_it_draws() {
        let entries = vec![ProjectWorktreeEntry {
            path: PathBuf::from("/repo/managed"),
            branch_name: "feature".to_string(),
            branch: Some("feature".to_string()),
            made_by: dux_core::worker::WorktreeMaker::Dux,
            checkout: None,
            holder: Some(dux_core::worker::WorktreeHolder {
                session_id: "s1".to_string(),
                name: "s1".to_string(),
            }),
            folder: dux_core::worker::WorktreeFolder::ProjectFolder,
            made_for_other: None,
            folder_gone: false,
            locked: false,
        }];

        let rows = project_worktree_visual_rows(&entries, Listing::Loaded, None);

        assert!(
            rows.iter()
                .any(|row| matches!(row, ProjectWorktreeVisualRow::Header("Already Has Agent"))),
            "{rows:?}"
        );
        let empty = rows
            .iter()
            .find_map(|row| match row {
                ProjectWorktreeVisualRow::Empty(text) => Some(text.as_str()),
                _ => None,
            })
            .expect("the empty row");
        assert_eq!(
            empty,
            "No available worktrees. Worktrees that already have agents are shown below."
        );
    }

    /// Every kind of row sits under exactly one heading, the headings in one
    /// order: rows to pick, rows of unknown maker, rows an agent holds, rows no
    /// agent holds that cannot be picked, the project's checkout. A held row
    /// whose maker is unknown stays under the unknown-maker heading.
    #[test]
    fn the_worktree_picker_puts_each_row_under_exactly_one_heading() {
        use dux_core::worker::{MakerDoubt, WorktreeCheckout, WorktreeHolder, WorktreeMaker};
        let row = |name: &str, made_by| ProjectWorktreeEntry {
            path: PathBuf::from(format!("/repo/{name}")),
            branch_name: name.to_string(),
            branch: Some(name.to_string()),
            made_by,
            checkout: None,
            holder: None,
            folder: dux_core::worker::WorktreeFolder::ProjectFolder,
            made_for_other: None,
            folder_gone: false,
            locked: false,
        };
        let holder = || {
            Some(WorktreeHolder {
                session_id: "s1".to_string(),
                name: "tidy-otter".to_string(),
            })
        };
        let mut checkout = row("main", WorktreeMaker::Person);
        checkout.checkout = Some(WorktreeCheckout::ThisProject);
        let mut held = row("held", WorktreeMaker::Dux);
        held.holder = holder();
        let mut gone = row("gone", WorktreeMaker::Dux);
        gone.folder_gone = true;
        let mut unknown_held = row(
            "unknown-held",
            WorktreeMaker::Unknown(MakerDoubt::ThroughLink),
        );
        unknown_held.holder = holder();
        let entries = vec![
            checkout,
            held,
            gone,
            unknown_held,
            row("linked", WorktreeMaker::Unknown(MakerDoubt::ThroughLink)),
            row("free", WorktreeMaker::Dux),
        ];

        let rows = project_worktree_visual_rows(&entries, Listing::Loaded, None);

        let mut layout = Vec::new();
        for row in &rows {
            match row {
                ProjectWorktreeVisualRow::Header(heading) => layout.push(heading.to_string()),
                ProjectWorktreeVisualRow::Entry(index) => {
                    layout.push(entries[*index].branch_name.clone());
                }
                ProjectWorktreeVisualRow::Empty(text) => panic!("unexpected note {text}"),
            }
        }
        assert_eq!(
            layout,
            [
                "Available Worktrees",
                "free",
                UNKNOWN_MAKER_HEADING,
                "unknown-held",
                "linked",
                "Already Has Agent",
                "held",
                "Unavailable",
                "gone",
                "Project Checkout",
                "main",
            ]
        );
    }

    #[test]
    fn terminal_selection_ordered_forward() {
        let sel = TerminalSelection {
            anchor: TermGridPos { row: 2, col: 5 },
            end: TermGridPos { row: 4, col: 10 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: CenterPart::Main,
        };
        let (start, end) = sel.ordered();
        assert_eq!(start, TermGridPos { row: 2, col: 5 });
        assert_eq!(end, TermGridPos { row: 4, col: 10 });
    }

    #[test]
    fn terminal_selection_ordered_reverse() {
        let sel = TerminalSelection {
            anchor: TermGridPos { row: 4, col: 10 },
            end: TermGridPos { row: 2, col: 5 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: CenterPart::Main,
        };
        let (start, end) = sel.ordered();
        assert_eq!(start, TermGridPos { row: 2, col: 5 });
        assert_eq!(end, TermGridPos { row: 4, col: 10 });
    }

    #[test]
    fn terminal_selection_ordered_same_row() {
        let sel = TerminalSelection {
            anchor: TermGridPos { row: 3, col: 15 },
            end: TermGridPos { row: 3, col: 5 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: CenterPart::Main,
        };
        let (start, end) = sel.ordered();
        assert_eq!(start, TermGridPos { row: 3, col: 5 });
        assert_eq!(end, TermGridPos { row: 3, col: 15 });
    }

    #[test]
    fn terminal_selection_contains_single_row() {
        let sel = TerminalSelection {
            anchor: TermGridPos { row: 3, col: 5 },
            end: TermGridPos { row: 3, col: 10 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: CenterPart::Main,
        };
        assert!(sel.contains(3, 5));
        assert!(sel.contains(3, 7));
        assert!(sel.contains(3, 10));
        assert!(!sel.contains(3, 4));
        assert!(!sel.contains(3, 11));
        assert!(!sel.contains(2, 7));
        assert!(!sel.contains(4, 7));
    }

    #[test]
    fn terminal_selection_contains_multi_row() {
        let sel = TerminalSelection {
            anchor: TermGridPos { row: 2, col: 10 },
            end: TermGridPos { row: 4, col: 5 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: CenterPart::Main,
        };
        // First row: from anchor col to end of line.
        assert!(sel.contains(2, 10));
        assert!(sel.contains(2, 50));
        assert!(!sel.contains(2, 9));
        // Middle row: fully selected.
        assert!(sel.contains(3, 0));
        assert!(sel.contains(3, 100));
        // Last row: from start of line to end col.
        assert!(sel.contains(4, 0));
        assert!(sel.contains(4, 5));
        assert!(!sel.contains(4, 6));
        // Outside rows.
        assert!(!sel.contains(1, 10));
        assert!(!sel.contains(5, 0));
    }

    #[test]
    fn terminal_selection_contains_reverse_anchor() {
        // Anchor after end: should still work via ordered().
        let sel = TerminalSelection {
            anchor: TermGridPos { row: 4, col: 5 },
            end: TermGridPos { row: 2, col: 10 },
            dragging: false,
            origin: SelectionOrigin::default(),
            part: CenterPart::Main,
        };
        assert!(sel.contains(2, 10));
        assert!(sel.contains(3, 0));
        assert!(sel.contains(4, 5));
        assert!(!sel.contains(2, 9));
        assert!(!sel.contains(4, 6));
    }

    /// A selection recorded at scrollback offset 4 with 100 lines of history.
    /// Every translation case below starts from this one frame.
    fn anchored_selection() -> TerminalSelection {
        TerminalSelection {
            anchor: TermGridPos { row: 10, col: 0 },
            end: TermGridPos { row: 10, col: 3 },
            dragging: false,
            origin: SelectionOrigin {
                scrollback_offset: 4,
                scrollback_total: 100,
                ..Default::default()
            },
            part: CenterPart::Main,
        }
    }

    /// Scrolling UP by 5 leaves history alone and pushes the text 5 rows DOWN
    /// the screen, so the cell now at row 15 is the one recorded at row 10.
    #[test]
    fn to_origin_row_follows_a_user_scroll_up() {
        let sel = anchored_selection();
        let now = SelectionOrigin {
            scrollback_offset: 9,
            scrollback_total: 100,
            ..Default::default()
        };
        assert_eq!(sel.to_origin_row(15, now), Some(10));
        assert!(sel.contains_live(15, 1, now));
        // The old screen row now holds different text and must not highlight.
        assert!(!sel.contains_live(10, 1, now));
    }

    /// At the live edge the offset stays 0 while history grows, so 3 new lines
    /// carry the text 3 rows UP: row 10 then is row 7 now.
    #[test]
    fn to_origin_row_follows_output_at_the_live_edge() {
        let sel = TerminalSelection {
            origin: SelectionOrigin {
                scrollback_offset: 0,
                scrollback_total: 100,
                ..Default::default()
            },
            ..anchored_selection()
        };
        let now = SelectionOrigin {
            scrollback_offset: 0,
            scrollback_total: 103,
            ..Default::default()
        };
        assert_eq!(sel.to_origin_row(7, now), Some(10));
        assert!(sel.contains_live(7, 1, now));
        assert!(!sel.contains_live(10, 1, now));
    }

    /// While the user is scrolled back, alacritty bumps `display_offset` in
    /// step with the history it grows, so the two deltas cancel and the text
    /// does not move. The selection must not move either.
    #[test]
    fn to_origin_row_holds_still_for_output_while_scrolled_back() {
        let sel = anchored_selection();
        let now = SelectionOrigin {
            scrollback_offset: 7,
            scrollback_total: 103,
            ..Default::default()
        };
        assert_eq!(sel.to_origin_row(10, now), Some(10));
        assert!(sel.contains_live(10, 1, now));
    }

    /// Scrolling back far enough brings text from ABOVE the recorded viewport
    /// onto the screen. Those rows translate to negative numbers, and the
    /// translation must say so rather than wrap into a bogus `u16` row that
    /// would highlight and copy the wrong line.
    #[test]
    fn to_origin_row_refuses_rows_from_above_the_recorded_viewport() {
        let sel = anchored_selection();
        let now = SelectionOrigin {
            scrollback_offset: 9,
            scrollback_total: 100,
            ..Default::default()
        };
        // The user scrolled back 5, so live row 2 was row -3 when recorded.
        assert_eq!(sel.to_origin_row(2, now), None);
        assert!(!sel.contains_live(2, 1, now));
    }

    /// The opposite direction is NOT a refusal. After 20 lines of output at the
    /// live edge, live row 0 holds what was row 20, which is a real recorded
    /// row and translates cleanly. What went off the top of the screen simply
    /// stops appearing among live cells, so it is dropped from the copy without
    /// the translation ever being asked about it.
    #[test]
    fn to_origin_row_still_answers_after_the_text_slid_up() {
        let sel = TerminalSelection {
            origin: SelectionOrigin {
                scrollback_offset: 0,
                scrollback_total: 100,
                ..Default::default()
            },
            ..anchored_selection()
        };
        let now = SelectionOrigin {
            scrollback_offset: 0,
            scrollback_total: 120,
            ..Default::default()
        };
        assert_eq!(sel.to_origin_row(0, now), Some(20));
    }

    /// Write a harmless executable stand-in for `gh`, so a test that trips an
    /// off-to-on transition spawns the probe against it rather than shelling out
    /// to the real `gh` (which would need a network call and a real login). The
    /// script itself is dux-core's one shared builder; only the body is ours.
    fn stand_in_gh(dir: &std::path::Path) -> std::ffi::OsString {
        dux_core::gh::probe_test_support::stand_in_gh(dir, "exit 0").into()
    }

    /// The palette toggle is one of the four off-to-on transitions that must
    /// re-ask `gh` which hosts it can serve. Without it a user who logs in to
    /// their enterprise host and then enables the integration would be stuck
    /// with the answer dux computed at boot.
    #[test]
    fn the_palette_toggle_re_runs_the_host_probe() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let dir = tempfile::tempdir().expect("tempdir");
        app.engine.gh_probe.program = stand_in_gh(dir.path());
        app.engine.github_integration_enabled = false;
        app.engine.config.ui.github_integration = false;
        assert_eq!(app.engine.gh_probe.generation, 0);

        app.execute_command("toggle-github-integration")
            .expect("toggle on");
        assert_eq!(
            app.engine.gh_probe.generation, 1,
            "enabling re-runs the probe",
        );

        app.execute_command("toggle-github-integration")
            .expect("toggle off");
        assert_eq!(
            app.engine.gh_probe.generation, 1,
            "disabling asks gh nothing new",
        );

        app.execute_command("toggle-github-integration")
            .expect("toggle on again");
        assert_eq!(
            app.engine.gh_probe.generation, 2,
            "off and on again re-runs the probe a second time",
        );
    }

    /// The palette gates the pull-request commands on the LIVE status, so a
    /// re-check that finds `gh` working brings them back without a restart. The
    /// same engine value the web publishes is read here on every keystroke.
    #[test]
    fn palette_gating_follows_the_live_gh_status() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = crate::model::GhStatus::Unreachable;
        let names = |app: &App| -> Vec<String> {
            app.filtered_palette_commands("")
                .into_iter()
                .filter_map(|binding| binding.palette_name.map(str::to_string))
                .collect()
        };

        assert!(!names(&app).contains(&"new-agent-from-pr".to_string()));
        // The way back is offered precisely while gh does not work.
        assert!(names(&app).contains(&"recheck-github".to_string()));

        app.engine.gh_status = crate::model::GhStatus::Available;
        assert!(
            names(&app).contains(&"new-agent-from-pr".to_string()),
            "the PR command returns with no restart",
        );
        assert!(
            names(&app).contains(&"recheck-github".to_string()),
            "and the re-check does not vanish once it has worked",
        );

        app.engine.github_integration_enabled = false;
        assert!(
            !names(&app).contains(&"recheck-github".to_string()),
            "with the integration off there is nothing to re-check",
        );
    }

    #[test]
    fn the_palette_re_check_asks_gh_again() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let dir = tempfile::tempdir().expect("tempdir");
        app.engine.gh_probe.program = stand_in_gh(dir.path());
        app.engine.github_integration_enabled = true;
        app.engine.gh_status = crate::model::GhStatus::Unreachable;

        app.execute_command("recheck-github")
            .expect("palette re-check");

        assert_eq!(app.engine.gh_probe.generation, 1, "it launched the probe");
        assert!(
            app.engine.gh_probe.announce_outcome,
            "and the outcome is reported even if it does not change",
        );
    }

    /// The terminal UI's two off-to-on sites obey the same rule as the web's:
    /// launch the probe, arm nothing. Counted, because the failure mode is
    /// multiplication rather than absence: acting on the pre-probe status armed
    /// a refresh that the probe's completion then armed again, and each enable
    /// left another permanent poller behind.
    #[test]
    fn the_tui_off_to_on_sites_arm_nothing_until_the_probe_answers() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let dir = tempfile::tempdir().expect("tempdir");
        app.engine.gh_probe.program = stand_in_gh(dir.path());
        app.engine.github_integration_enabled = false;
        app.engine.config.ui.github_integration = false;
        // The stale answer an enable must NOT act on: gh looked available when
        // the integration was last on, and nothing has re-checked since.
        app.engine.gh_status = crate::model::GhStatus::Available;

        app.execute_command("toggle-github-integration")
            .expect("palette toggle on");
        assert_eq!(
            (
                app.engine.pr_sync.refresh_starts(),
                app.engine.pr_sync.poller_starts(),
            ),
            (0, 0),
            "the palette toggle must arm no refresh and no poller of its own",
        );
        assert_eq!(app.engine.gh_probe.generation, 1, "it launched the probe");

        // The same flip arriving through a config reload.
        app.execute_command("toggle-github-integration")
            .expect("palette toggle off");
        let mut config = app.engine.config.clone();
        config.ui.github_integration = true;
        app.apply_reloaded_config(config);
        assert_eq!(
            (
                app.engine.pr_sync.refresh_starts(),
                app.engine.pr_sync.poller_starts(),
            ),
            (0, 0),
            "nor may an off-to-on config reload",
        );
        assert_eq!(app.engine.gh_probe.generation, 2, "it launched the probe");
    }

    /// The other TUI transition: the same flip arriving through a config reload.
    #[test]
    fn a_tui_config_reload_that_enables_the_integration_re_runs_the_probe() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let dir = tempfile::tempdir().expect("tempdir");
        app.engine.gh_probe.program = stand_in_gh(dir.path());
        app.engine.github_integration_enabled = false;
        app.engine.config.ui.github_integration = false;

        let mut config = app.engine.config.clone();
        config.ui.github_integration = true;
        app.apply_reloaded_config(config.clone());
        assert_eq!(
            app.engine.gh_probe.generation, 1,
            "a reload that turns the integration on re-runs the probe",
        );

        // A reload that leaves it on with a settled, working answer is not a
        // transition and must not re-run it.
        app.engine.gh_status = dux_core::model::GhStatus::Available;
        app.apply_reloaded_config(config.clone());
        assert_eq!(app.engine.gh_probe.generation, 1);

        // One that leaves it on while `gh` is not usable re-checks, the same
        // rule the engine follows for every surface: reloading is one of the
        // ways a user retries after fixing `gh`.
        app.engine.gh_status = dux_core::model::GhStatus::NotInstalled;
        app.apply_reloaded_config(config);
        assert_eq!(app.engine.gh_probe.generation, 2);
    }

    /// A config the engine adopted after its own apply failed follows the
    /// same rule: the integration was already on and `gh` is not usable, so
    /// the reload re-checks it.
    #[test]
    fn an_adopted_config_re_checks_an_unusable_gh() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let dir = tempfile::tempdir().expect("tempdir");
        app.engine.gh_probe.program = stand_in_gh(dir.path());
        app.engine.github_integration_enabled = true;
        app.engine.config.ui.github_integration = true;
        app.engine.gh_status = dux_core::model::GhStatus::NotInstalled;
        let before = app.engine.config.clone();
        let generation = app.engine.gh_probe.generation;

        app.apply_reaction(dux_core::engine::EventReaction::ConfigAdopted {
            before: Box::new(before),
            github_was_enabled: true,
            error: "the session database could not be read".to_string(),
        });

        assert_eq!(app.engine.gh_probe.generation, generation.wrapping_add(1));
    }

    /// A config file that turns the option on and leaves both pane actions on
    /// Tab arrives without anyone toggling anything, so the reload is the only
    /// place that can say the pane now has no keyboard way out.
    #[test]
    fn a_tui_config_reload_warns_when_tab_reaches_agent_leaves_no_pane_chord() {
        let mut app = test_support::test_app(test_support::default_bindings());

        let mut config = app.engine.config.clone();
        config.ui.tab_reaches_agent = true;
        config
            .keys
            .bindings
            .insert("focus_next".to_string(), vec!["tab".to_string()]);
        config
            .keys
            .bindings
            .insert("focus_prev".to_string(), vec!["shift-tab".to_string()]);
        app.apply_reloaded_config(config.clone());

        let message = app.status.message();
        assert_eq!(
            app.status.tone(),
            StatusTone::Warning,
            "the reload must warn, got: {message}"
        );
        assert!(
            message.contains("no pane chord reaches dux") && message.contains("focus_next"),
            "the warning must say what is wrong and what to rebind, got: {message}"
        );

        // A reload that leaves a chord in place says nothing.
        config
            .keys
            .bindings
            .insert("focus_next".to_string(), vec!["ctrl-o".to_string()]);
        // The first reload's warning is a real warning about the user's config,
        // not a hint, so the queue is right to still be showing it and the
        // pre-clear stays: it is how "the second reload said nothing" can be
        // asserted at all.
        app.set_info(String::new());
        app.set_info("nothing to report");
        app.apply_reloaded_config(config);
        assert_eq!(
            app.status.message(),
            "nothing to report",
            "a reload with a surviving pane chord must not warn"
        );
    }

    /// `ui.status_clear_seconds` is one of the settings the web Preferences
    /// dialog writes, so the TUI's controller must adopt the reloaded value
    /// rather than keeping the lifetime it was constructed with.
    #[test]
    fn a_tui_config_reload_retunes_the_status_clear_lifetime() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let t0 = Instant::now();
        app.status
            .set(t0, None, StatusTone::Info, "something happened");

        let mut config = app.engine.config.clone();
        config.ui.status_clear_seconds = 1;
        app.apply_reloaded_config(config);

        app.status.tick(t0 + Duration::from_secs(2), BUSY_TIMEOUT);
        assert!(
            app.status.most_recent_tui().is_none(),
            "a two-second-old info status is gone once the lifetime is one second",
        );
    }

    /// The terminal UI applies a reload without going through
    /// `Engine::apply_reloaded_config`, so it has to retune the live poll loops
    /// itself or `ui.branch_sync_interval` stays a restart-only setting here.
    #[test]
    fn a_tui_config_reload_retunes_the_live_branch_sync_interval() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let mut config = app.engine.config.clone();
        config.ui.branch_sync_interval = 45;

        app.apply_reloaded_config(config);

        assert_eq!(
            app.engine
                .branch_sync_interval_secs
                .load(std::sync::atomic::Ordering::Relaxed),
            45,
        );
    }

    /// The project list a reloaded config carries, so a test can tell it from the
    /// store's own list.
    fn config_project_for_a_reload(app: &App, id: &str) -> crate::config::ProjectConfig {
        crate::config::ProjectConfig {
            id: id.to_string(),
            path: app.engine.paths.root.display().to_string(),
            name: Some("reloaded".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
        }
    }

    /// The apply of a reload whose worker could not build a project list, as the
    /// reload's answer hands it over.
    fn apply_a_reload_without_a_worker_list(app: &mut App) {
        app.engine.reloaded_projects = Some(dux_core::engine::ReloadProjects {
            at_start: app.engine.projects.clone(),
            built: None,
            silent: Vec::new(),
        });
        let mut config = app.engine.config.clone();
        config.projects = vec![config_project_for_a_reload(app, "from-config")];
        app.apply_reloaded_config(config);
    }

    /// A reload whose worker could not build the project list keeps the list on
    /// screen without asking the store, and asks for a reload whose worker builds
    /// it; when that one ends without a list, the list on screen still stays and
    /// nothing more is asked for.
    #[test]
    fn a_reload_without_a_worker_project_list_never_reads_the_store() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.engine
            .session_store
            .run_sql_for_tests("drop table projects");
        let on_screen: Vec<String> = app.engine.projects.iter().map(|p| p.id.clone()).collect();

        apply_a_reload_without_a_worker_list(&mut app);
        let ids: Vec<String> = app.engine.projects.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids, on_screen, "the list on screen stays");
        assert!(app.engine.reloading, "a reload is asked for to build it");

        let answer = next_reload_answer(&app);
        land_reload_answer(&mut app, answer);
        let ids: Vec<String> = app.engine.projects.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids, on_screen, "the list on screen still stays");
        assert!(!app.engine.reloading, "no third reload is asked for");
    }

    /// The same fallback writes no file either: the list in the store and the file
    /// is the follow-up reload's worker's to save, never the thread that draws the
    /// screen's.
    #[test]
    fn a_reload_without_a_worker_project_list_writes_no_config_file() {
        let mut app = test_support::test_app(test_support::default_bindings());
        assert!(
            !app.engine.paths.config_path.exists(),
            "the test starts with no config file"
        );
        // A reload already running leaves the branch without a worker of its own,
        // whose later write would be the list's, not this apply's.
        app.engine.reloading = true;
        apply_a_reload_without_a_worker_list(&mut app);

        assert!(
            !app.engine.paths.config_path.exists(),
            "the apply wrote config.toml"
        );
    }

    /// A follow-up reload that never starts, or that ends before it applies, does
    /// not use up the one asking: a later reload whose worker brings no list
    /// still asks for its own follow-up.
    #[test]
    fn a_follow_up_reload_that_never_applies_lets_a_later_reload_ask_for_one() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let writer = std::mem::replace(
            &mut app.engine.config_writer,
            dux_core::config_queue::ConfigWriteQueue::with_dead_writer(),
        );
        apply_a_reload_without_a_worker_list(&mut app);
        assert!(
            !app.engine.reloading,
            "the follow-up reload never starts while the writer will not pause, so its turn \
             is not spent"
        );
        app.engine.config_writer = writer;

        apply_a_reload_without_a_worker_list(&mut app);
        assert!(
            app.engine.reloading,
            "a later reload asks for its own follow-up"
        );

        // The follow-up finds no config file, so it ends before it applies.
        let answer = loop {
            let event = app
                .engine
                .worker_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the follow-up reload ends");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let reaction = app.engine.process_worker_event(answer);
        app.apply_reaction(reaction);
        assert!(!app.engine.reloading, "the follow-up reload ended");
        assert!(
            matches!(app.prompt, PromptState::ConfigReloadFailed { .. }),
            "the follow-up reload failed before it applied: {:?}",
            app.prompt
        );

        apply_a_reload_without_a_worker_list(&mut app);
        assert!(
            app.engine.reloading,
            "a reload after the failed follow-up asks for its own"
        );
        let answer = next_reload_answer(&app);
        land_reload_answer(&mut app, answer);
        assert!(!app.engine.reloading, "its follow-up ended");
    }

    /// The running reload's answer, as its worker hands it over.
    fn next_reload_answer(app: &App) -> WorkerEvent {
        loop {
            let event = app
                .engine
                .worker_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the reload ends");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                return event;
            }
        }
    }

    /// `answer` as a worker that read the file but could not build the
    /// project list hands it over.
    fn without_a_worker_list(answer: WorkerEvent) -> WorkerEvent {
        let WorkerEvent::ConfigReloadReady(result) = answer else {
            panic!("not a reload's answer");
        };
        let reloaded = (*result).expect("the worker read the file");
        WorkerEvent::ConfigReloadReady(Box::new(Ok(dux_core::worker::ReloadedConfig {
            projects: None,
            ..reloaded
        })))
    }

    /// Land a reload's answer as the run loop does.
    fn land_reload_answer(app: &mut App, answer: WorkerEvent) {
        let reaction = app.engine.process_worker_event(answer);
        app.apply_reaction(reaction);
    }

    /// A reload whose worker built a list that went stale asks for a follow-up;
    /// when that follow-up's worker cannot build a list, it still gets the one
    /// retry a failed worker is owed, and no more.
    #[test]
    fn a_follow_up_to_a_stale_list_whose_worker_builds_none_still_gets_its_retry() {
        let mut app = test_support::test_app(test_support::default_bindings());
        std::fs::write(&app.engine.paths.config_path, "[ui]\nleft_width_pct = 33\n")
            .expect("a config file");
        assert!(
            !app.engine.projects.is_empty(),
            "the test starts with projects"
        );
        // The worker built a list, but the projects changed while it ran.
        app.engine.reloaded_projects = Some(dux_core::engine::ReloadProjects {
            at_start: Vec::new(),
            built: Some(app.engine.projects.clone()),
            silent: Vec::new(),
        });
        let config = app.engine.config.clone();
        app.apply_reloaded_config(config);
        assert!(app.engine.reloading, "a follow-up builds the list");

        let answer = without_a_worker_list(next_reload_answer(&app));
        land_reload_answer(&mut app, answer);
        assert!(
            app.engine.reloading,
            "the follow-up whose worker built none gets its retry"
        );

        let answer = without_a_worker_list(next_reload_answer(&app));
        land_reload_answer(&mut app, answer);
        assert!(!app.engine.reloading, "no third reload is asked for");
    }

    /// A follow-up reload whose worker built and saved a list adopts it, and a
    /// reload asked later whose worker builds none is not taken for the worker
    /// that failed before the follow-up: it still asks for its own.
    #[test]
    fn a_follow_up_whose_worker_builds_a_list_lets_a_later_failed_worker_ask_again() {
        let mut app = test_support::test_app(test_support::default_bindings());
        std::fs::write(&app.engine.paths.config_path, "[ui]\nleft_width_pct = 33\n")
            .expect("a config file");
        // A reload whose worker built no list asks for a follow-up, and owes a
        // failed worker of that follow-up the one retry.
        apply_a_reload_without_a_worker_list(&mut app);
        assert!(app.engine.reloading, "a follow-up builds the list");

        // The follow-up's worker built and saved the list, and nothing changed
        // while it ran, so its apply takes the list.
        let answer = next_reload_answer(&app);
        land_reload_answer(&mut app, answer);
        assert!(!app.engine.reloading, "the follow-up ended");

        apply_a_reload_without_a_worker_list(&mut app);
        assert!(
            app.engine.reloading,
            "a later reload whose worker builds none asks for its own follow-up"
        );
    }

    /// A follow-up reload whose config the engine adopts while its own apply
    /// fails does not use up the one asking: a later reload whose worker brings
    /// no list still asks for its own follow-up.
    #[test]
    fn a_follow_up_reload_the_engine_adopts_lets_a_later_reload_ask_for_one() {
        let mut app = test_support::test_app(test_support::default_bindings());
        std::fs::write(&app.engine.paths.config_path, "[ui]\nleft_width_pct = 33\n")
            .expect("a config file");
        apply_a_reload_without_a_worker_list(&mut app);
        assert!(app.engine.reloading, "a follow-up builds the list");
        // A change waiting for the follow-up makes the engine apply its config
        // itself, and that apply cannot read the session database.
        let mut env = BTreeMap::new();
        env.insert("API".to_string(), "k".to_string());
        app.engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("the change waits for the reload");
        let answer = without_a_worker_list(next_reload_answer(&app));
        app.engine
            .session_store
            .run_sql_for_tests("drop table projects");
        land_reload_answer(&mut app, answer);
        assert!(!app.engine.reloading, "the follow-up ended");
        assert_eq!(
            app.engine.config.ui.left_width_pct, 33,
            "the engine adopted the follow-up's config"
        );

        apply_a_reload_without_a_worker_list(&mut app);
        assert!(
            app.engine.reloading,
            "a later reload asks for its own follow-up"
        );
        let answer = next_reload_answer(&app);
        land_reload_answer(&mut app, answer);
        assert!(!app.engine.reloading, "its follow-up ended");
    }

    /// A reentrant config reload (one already in flight) is queued behind it with an Info status
    /// and spawns no worker, so `reload_config_from_disk` must NOT set the
    /// "Reloading…" busy. Doing so would clobber the Info and strand a spinner
    /// that nothing would ever clear.
    #[test]
    fn reentrant_reload_does_not_strand_a_busy() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.engine.reloading = true; // pretend a reload is already in flight

        app.reload_config_from_disk().expect("reload returns Ok");

        assert_ne!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "a rejected reload must not show a busy spinner, got: {}",
            app.status.text(),
        );
        assert!(
            app.status.message().contains("already running"),
            "the engine's Info must survive, got: {}",
            app.status.message(),
        );
    }

    /// Quitting the TUI must SIGTERM the running agents (the analogue of the
    /// server's shutdown path) so they get a grace window to save state, rather
    /// than being hard-killed by `PtyClient::drop`. We drive the wind-down step
    /// directly because the full run loop needs a TTY.
    #[test]
    fn shutdown_agents_gracefully_terminates_running_provider() {
        let mut app = test_support::test_app(test_support::default_bindings());

        // `cat` ignores EOF-less stdin and runs until signalled, so it can only
        // be gone if the graceful SIGTERM actually reached it.
        let client =
            crate::pty::PtyClient::spawn("cat", &[], std::path::Path::new("/tmp"), 24, 80, 1000)
                .expect("spawn cat for test");
        app.engine
            .providers
            .insert(TabId::new("session-1-slot"), client);

        app.shutdown_agents_gracefully();

        let client = app
            .engine
            .providers
            .get_mut(TabIdRef::new("session-1-slot"))
            .unwrap();
        assert!(
            client.is_exited() || client.try_wait().is_some(),
            "cat should have exited after the graceful SIGTERM on quit"
        );
        let session = app
            .engine
            .sessions
            .iter()
            .find(|s| s.id == "session-1")
            .unwrap();
        assert_eq!(session.status, SessionStatus::Detached);
    }

    /// Winds the app's engine down for a quit with a removal worker that outlasts
    /// the children's stop, returning every line the quit said.
    fn quit_lines_over_a_slow_removal(
        app: &mut App,
        removal: std::time::Duration,
        abort_after: Option<std::time::Duration>,
    ) -> (Vec<String>, std::time::Duration) {
        app.engine
            .removal_workers
            .push(std::thread::spawn(move || std::thread::sleep(removal)));
        let flag = Arc::clone(&app.shutdown_flag);
        if let Some(after) = abort_after {
            std::thread::spawn(move || {
                std::thread::sleep(after);
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }
        let mut lines = Vec::new();
        let started = std::time::Instant::now();
        wind_down_for_quit(
            &mut app.engine,
            std::time::Duration::from_secs(10),
            &app.shutdown_flag,
            |line| lines.push(line.to_string()),
        );
        (lines, started.elapsed())
    }

    fn says_it_waits_for_removals(lines: &[String]) -> bool {
        lines
            .iter()
            .any(|line| line.contains("worktree removal") && line.contains("before quitting"))
    }

    /// A quit with no agent or terminal running still finishes the worktree
    /// removals of deleted agents, and says it is waiting for them.
    #[test]
    fn a_quit_with_nothing_running_waits_for_the_removals_and_says_so() {
        let mut app = test_support::test_app(test_support::default_bindings());

        let (lines, elapsed) =
            quit_lines_over_a_slow_removal(&mut app, std::time::Duration::from_millis(600), None);

        assert!(says_it_waits_for_removals(&lines), "{lines:?}");
        assert!(
            lines.iter().any(|line| line.contains("Finished every")),
            "no sentence for the finished removals: {lines:?}"
        );
        assert!(
            elapsed >= std::time::Duration::from_millis(500),
            "the quit returned after {elapsed:?}, before the removal finished"
        );
        assert!(
            app.engine
                .removal_workers
                .iter()
                .all(std::thread::JoinHandle::is_finished),
            "a removal was still running after the quit"
        );
    }

    /// A quit with nothing open but a terminal a person closed waits for it
    /// inside the quit's wait, says so, and force-stops it at the end.
    #[test]
    fn a_quit_with_only_a_closing_terminal_waits_for_it_and_says_so() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.engine.config.terminal.command = "sh".to_string();
        app.engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done".to_string(),
        ];
        let (id, _) = app
            .engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal to close");
        let ready_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app.engine.companion_terminals[&id].client.has_output() {
            assert!(
                std::time::Instant::now() < ready_by,
                "the shell never printed"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: id,
                force: false,
            })
            .expect("closed");
        let grace = std::time::Duration::from_millis(400);

        let mut lines = Vec::new();
        let started = std::time::Instant::now();
        wind_down_for_quit(&mut app.engine, grace, &app.shutdown_flag, |line| {
            lines.push(line.to_string());
        });

        assert!(started.elapsed() >= grace, "the quit did not wait");
        assert_eq!(
            lines,
            vec![dux_core::engine::format_closing_wait_start(
                dux_core::engine::ClosingLeft {
                    terminals: 1,
                    tabs: 0
                },
                grace
            )],
            "the wait is said, and nothing counts the closing terminal"
        );
        let killed_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app.engine.closing_programs_left().is_empty() {
            assert!(
                std::time::Instant::now() < killed_by,
                "the quit did not force-stop it"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// With a terminal running the wait for the removals comes after the result
    /// line of the children.
    #[test]
    fn a_quit_with_a_terminal_says_the_removal_wait_after_the_children_result() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.engine.config.terminal.command = "sh".to_string();
        app.engine.config.terminal.args = vec!["-c".to_string(), "exec sleep 120".to_string()];
        app.engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal to wind down");

        let (lines, _) =
            quit_lines_over_a_slow_removal(&mut app, std::time::Duration::from_millis(600), None);

        let wait_at = lines
            .iter()
            .position(|line| line.contains("before quitting"))
            .unwrap_or_else(|| panic!("no wait sentence in {lines:?}"));
        let result_at = lines
            .iter()
            .position(|line| line.contains("exited"))
            .unwrap_or_else(|| panic!("no result line in {lines:?}"));
        assert!(result_at < wait_at, "{lines:?}");
    }

    /// A second interrupt during the wait for the removals cuts it short and the
    /// quit says that removals are left for the next start.
    #[test]
    fn a_second_interrupt_cuts_the_removal_wait_short() {
        let mut app = test_support::test_app(test_support::default_bindings());

        let (lines, elapsed) = quit_lines_over_a_slow_removal(
            &mut app,
            std::time::Duration::from_secs(8),
            Some(std::time::Duration::from_millis(300)),
        );

        assert!(says_it_waits_for_removals(&lines), "{lines:?}");
        assert!(
            elapsed < std::time::Duration::from_secs(4),
            "the interrupt did not cut the wait short: {elapsed:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("unfinished")),
            "no sentence for the unfinished removals: {lines:?}"
        );
    }

    #[test]
    fn shutdown_agents_gracefully_uses_the_top_level_timeout_not_server() {
        // The TUI quit path must read the top-level
        // `shutdown_timeout_seconds`, not `[server]` and not the 30s
        // default. We set the top-level value to 1s and the server value to a much
        // larger 20s, then time a quit with a SIGTERM-ignoring agent. If the call
        // site read the wrong field, the wait would be ~20s (or the 30s default)
        // instead of ~1s.
        let mut app = test_support::test_app(test_support::default_bindings());
        app.engine.config.shutdown_timeout_seconds = 1;
        app.engine.config.server.shutdown_timeout_seconds = 20;

        // `trap '' TERM HUP` makes the shell ignore the whole graceful salvo
        // (`terminate()` sends SIGTERM then SIGHUP); `echo ready` marks the
        // trap as installed; the busy loop keeps it alive until force-killed.
        let client = crate::pty::PtyClient::spawn(
            "sh",
            &[
                "-c".to_string(),
                "trap '' TERM HUP; echo ready; while true; do :; done".to_string(),
            ],
            std::path::Path::new("/tmp"),
            24,
            80,
            1000,
        )
        .expect("spawn sigterm-ignorer for test");
        app.engine
            .providers
            .insert(TabId::new("session-1-slot"), client);

        // Wait until the trap is installed before quitting.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !app
            .engine
            .providers
            .get(TabIdRef::new("session-1-slot"))
            .unwrap()
            .has_output()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "ignorer never readied"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let start = std::time::Instant::now();
        app.shutdown_agents_gracefully();
        let elapsed = start.elapsed();

        assert!(
            elapsed >= std::time::Duration::from_millis(900),
            "the 1s top-level grace should have been waited out, took {elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "a ~1s top-level grace was configured, but the wait took {elapsed:?}; \
             the quit path likely read [server] (20s) or the 30s default instead"
        );
    }

    /// Proves the mechanism behind the TUI↔server graceful-shutdown handoff and
    /// why `serve_with_engine` must NOT reset SIGINT/SIGTERM to `SIG_DFL` on a
    /// flip-back. Both surfaces register through the same process-global
    /// `signal-hook-registry`, which installs its master OS handler exactly once
    /// per signal and routes a delivered signal to whatever actions are live.
    ///
    /// We use `SIGURG` (default action: ignore) so a *dormant* handler plus a
    /// `raise` cannot terminate the test process; a missed signal shows up as an
    /// unset flag, not a killed test. `raise` delivers synchronously to the
    /// calling thread, so the handler has run by the time it returns.
    #[test]
    fn signal_hook_master_handler_survives_reregistration_but_not_sig_dfl_reset() {
        // Phase 1, the flip we rely on: register, unregister (flip to server),
        // then register again (resume the TUI). The signal still reaches the
        // freshly registered flag, because the master handler stays installed.
        let first = Arc::new(AtomicBool::new(false));
        let first_id =
            signal_hook::flag::register(libc::SIGURG, Arc::clone(&first)).expect("register SIGURG");
        signal_hook::low_level::unregister(first_id);

        let after_resume = Arc::new(AtomicBool::new(false));
        let resume_id = signal_hook::flag::register(libc::SIGURG, Arc::clone(&after_resume))
            .expect("re-register SIGURG after a flip");
        // SAFETY: SIGURG is ignored by default, and the only handler installed for
        // it is signal-hook's, which sets an atomic flag; raising it on this
        // thread runs nothing else.
        unsafe { libc::raise(libc::SIGURG) };
        assert!(
            after_resume.load(Ordering::SeqCst),
            "a re-registered handler must still fire: this is what lets a resumed \
             TUI catch SIGTERM and wind agents down gracefully"
        );
        signal_hook::low_level::unregister(resume_id);

        // Phase 2: if the web server forced the OS disposition back to SIG_DFL
        // (via `libc::signal`), the registry would NOT re-arm on the resume's
        // register (the slot already exists, so no fresh `sigaction`), leaving
        // the TUI handler dormant.
        let pre_reset = Arc::new(AtomicBool::new(false));
        let pre_reset_id = signal_hook::flag::register(libc::SIGURG, Arc::clone(&pre_reset))
            .expect("register SIGURG before reset");
        signal_hook::low_level::unregister(pre_reset_id);
        // SAFETY: restoring SIGURG's default disposition (ignore) installs no
        // handler, so nothing runs in signal context.
        unsafe { libc::signal(libc::SIGURG, libc::SIG_DFL) };

        let dormant = Arc::new(AtomicBool::new(false));
        let dormant_id = signal_hook::flag::register(libc::SIGURG, Arc::clone(&dormant))
            .expect("re-register SIGURG after a SIG_DFL reset");
        // SAFETY: SIGURG is ignored by default, and the only handler installed for
        // it is signal-hook's, which sets an atomic flag; raising it on this
        // thread runs nothing else.
        unsafe { libc::raise(libc::SIGURG) };
        assert!(
            !dormant.load(Ordering::SeqCst),
            "after a SIG_DFL reset the re-registration cannot re-arm the OS \
             disposition, so the handler is dormant: exactly why serve_with_engine \
             must not perform that reset"
        );
        signal_hook::low_level::unregister(dormant_id);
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
    fn show_held_back_variables_tells_two_tabs_of_one_provider_apart() {
        let mut app = test_app(default_bindings());
        let session = app
            .selected_session()
            .cloned()
            .expect("an agent is selected");
        let tab = dux_core::model::AgentTab {
            id: "tab-2".to_string(),
            session_id: session.id.clone(),
            provider: session.provider.clone(),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        app.engine.agent_tabs.insert(TabId::new("tab-2"), tab);
        for id in [session.slot_tab_id().as_str(), "tab-2"] {
            let client = dux_core::pty::PtyClient::spawn(
                "sh",
                &["-c".to_string(), "sleep 5".to_string()],
                std::path::Path::new("."),
                10,
                10,
                100,
            )
            .expect("spawn pty");
            app.engine.providers.insert(TabId::new(id), client);
        }
        app.show_held_back_variables();
        let PromptState::AgentInfo(info) = &app.prompt else {
            panic!("{:?}", app.prompt);
        };
        let first_names: Vec<&str> = info.paragraphs[..2]
            .iter()
            .filter_map(|paragraph| {
                paragraph
                    .segments()
                    .iter()
                    .find_map(|segment| match segment {
                        dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                        dux_core::prose::ProseSegment::Text(_) => None,
                    })
            })
            .collect();
        assert_eq!(first_names.len(), 2, "{:?}", info.paragraphs);
        assert_eq!(first_names[1], format!("{} 2", first_names[0]));
    }

    #[test]
    fn show_held_back_variables_without_selection_sets_error() {
        let mut app = test_app(default_bindings());
        app.selected_left = 0;
        app.show_held_back_variables();
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
    }

    #[test]
    fn show_held_back_variables_for_an_agent_with_nothing_running_says_so() {
        let mut app = test_app(default_bindings());
        app.show_held_back_variables();
        let PromptState::AgentInfo(info) = &app.prompt else {
            panic!("{:?}", app.prompt);
        };
        assert_eq!(info.title, "Held-back variables");
        assert_eq!(
            info.paragraphs,
            [dux_core::agent_environment::nothing_running_prose()]
        );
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
        tx.send(("someone-else".to_string(), Ok(true))).unwrap();
        app.drain_rename_pushed_probe();
        assert!(matches!(
            app.prompt,
            PromptState::RenameSession { pushed: false, .. }
        ));

        let (tx, rx) = std::sync::mpsc::channel();
        app.rename_pushed_rx = Some(rx);
        tx.send(("session-1".to_string(), Ok(true))).unwrap();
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

    /// The `refresh-changes` palette command has to be listed by the palette and
    /// has to leave the status line on a FINAL state. A `Busy` that nothing
    /// replaces would sit there as a spinner forever.
    #[test]
    fn refresh_changes_command_is_listed_and_resolves_its_busy() {
        let mut app = test_app(default_bindings());
        // The working copy a read is made in is a repository's top level.
        let made = dux_core::test_git::fixture_git()
            .args(["init", "-q"])
            .arg(app.engine.sessions[0].directory())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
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
    fn any_row_animating_tracks_an_unseen_failure_only_while_the_dot_is_drawn() {
        use dux_core::engine::tab_status::TurnFailure;
        let mut app = test_app(default_bindings());
        app.engine.sessions[0].status = crate::model::SessionStatus::Active;
        assert!(!app.any_row_animating());

        crate::app::test_support::report_a_failed_turn(
            &mut app,
            "session-1-slot",
            TurnFailure::Seen,
        );
        assert!(
            !app.any_row_animating(),
            "a failure looked at does not blink"
        );

        crate::app::test_support::report_a_failed_turn(
            &mut app,
            "session-1-slot",
            TurnFailure::Unseen,
        );
        assert!(app.any_row_animating(), "the blinking dot needs frames");

        app.engine.config.ui.attention_indicator = false;
        assert!(
            !app.any_row_animating(),
            "with the indicator off the failure is drawn as looked at"
        );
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
}

#[cfg(test)]
mod pinned_warning_tests {
    use super::*;
    use crate::statusline::LiveStatusKeys;
    use std::time::{Duration, Instant};

    const WINDOW: Duration = Duration::from_secs(6);

    /// The helper retires ITS OWN message and nobody else's. It runs on every
    /// selection move, so "clear the unkeyed line" is far too broad a gesture
    /// for it: another producer's standing warning about something the user
    /// still has to do would go with it every time they pressed Down.
    #[test]
    fn retiring_the_missing_project_warning_leaves_another_producers_warning_alone() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.status.set_clear_after(WINDOW);
        app.engine.projects[0].path_missing = true;
        let elsewhere = standalone_row(&mut app);
        let missing_row = missing_project_row(&mut app);

        app.set_pinned_warning("Restart dux to apply the new settings.");
        app.select_left_agent_item(missing_row);
        app.select_left_agent_item(elsewhere);

        let message = app.status.message();
        assert!(
            message.contains("Restart dux to apply"),
            "the other producer's warning must still be on the line: {message}"
        );
    }

    /// And it retires its own message wherever that message has ended up. Asking
    /// "is mine the newest unkeyed one" and then clearing the unkeyed line is two
    /// guesses: the moment somebody else writes, the first guess says no, the
    /// clear never runs, and a warning about a project the user is no longer
    /// looking at stays queued.
    #[test]
    fn the_missing_project_warning_is_retired_even_once_another_message_has_arrived() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.status.set_clear_after(WINDOW);
        app.engine.projects[0].path_missing = true;
        let elsewhere = standalone_row(&mut app);
        let missing_row = missing_project_row(&mut app);

        app.select_left_agent_item(missing_row);
        app.set_info("Something else happened.");
        app.select_left_agent_item(elsewhere);

        let message = app.status.message();
        assert!(
            !message.contains("Project path not found"),
            "the warning is about a row the user has left: {message}"
        );
        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|entry| !entry.message.contains("Project path not found")),
            "and it is not queued behind anything either: {:?}",
            app.status.snapshot()
        );
    }

    /// A warning that stays true for as long as the user leaves a row selected
    /// is not a transient: the row is still there, so the reason is too. And
    /// moving off the row is what retires it, through the real selection path.
    #[test]
    fn the_missing_project_warning_holds_the_line_while_its_row_is_selected_and_goes_when_it_is_not()
     {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.status.set_clear_after(WINDOW);
        app.engine.projects[0].path_missing = true;
        let elsewhere = standalone_row(&mut app);
        let missing_row = missing_project_row(&mut app);

        app.select_left_agent_item(missing_row);
        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("Project path not found"),
            "the warning must be on the line: {message}"
        );
        let (_, _, warning) = app
            .status
            .most_recent_tui_status()
            .expect("the warning is on the line");
        assert!(
            warning.segments().is_some_and(|segments| segments.contains(
                &dux_core::prose::ProseSegment::Name {
                    name: app.engine.projects[0].path.clone(),
                    quoted: false,
                }
            )),
            "the folder that is missing is a chip: {:?}",
            warning.segments()
        );

        let now = Instant::now();
        let _ = app
            .status
            .tick(now + WINDOW * 4, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            app.status
                .most_recent_tui()
                .is_some_and(|(_, message)| message.contains("Project path not found")),
            "it must survive the warning window while the row stays selected"
        );

        // Moving to a row with no missing project is what retires it, and the
        // move goes through the same path a Down key takes.
        app.select_left_agent_item(elsewhere);
        // The empty message the clear writes now empties the line outright
        // rather than leaving an empty entry sitting on it: with a queue behind
        // the line, an empty message is a clear and not a thing to read.
        assert_eq!(
            app.status.most_recent_tui().map(|(_, message)| message),
            None,
            "leaving the row must clear the warning"
        );
    }

    /// The missing-project warning clears ITS OWN message and nothing else. It
    /// runs on every selection move, so clearing whatever warning happens to be
    /// on the line wipes standing warnings the user still has to act on.
    #[test]
    fn moving_the_selection_leaves_another_producers_pinned_warning_alone() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.status.set_clear_after(WINDOW);
        let elsewhere = standalone_row(&mut app);
        let agent_row = missing_project_row(&mut app);

        // No project is missing here: the restart warning is the only thing on
        // the line, and it is owed until the user restarts.
        app.set_pinned_warning(workers::server_restart_warning(
            workers::BackgroundServing::Serving,
            &["port"],
        ));
        app.select_left_agent_item(agent_row);
        app.select_left_agent_item(elsewhere);
        assert!(
            app.status
                .most_recent_tui()
                .is_some_and(|(_, message)| message.contains("start it again")),
            "moving the selection must not wipe a warning it never wrote: {}",
            app.status.text()
        );
    }

    /// The seeded managed agent's row, whose project is the one tests mark
    /// missing.
    fn missing_project_row(app: &mut App) -> usize {
        app.rebuild_left_items();
        app.left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 0))
            .expect("the seeded agent needs a row")
    }

    /// A second row to move onto: a standalone agent has no project at all, so
    /// selecting it can never be the missing-project case.
    fn standalone_row(app: &mut App) -> usize {
        if !app
            .engine
            .sessions
            .iter()
            .any(|session| session.id == "standalone-1")
        {
            let mut standalone = app.engine.sessions[0].clone();
            standalone.id = "standalone-1".to_string();
            standalone.workspace =
                dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace::chosen(
                    app.engine.paths.root.to_string_lossy().to_string(),
                ));
            app.engine.sessions.push(standalone);
        }
        app.rebuild_left_items();
        app.left_items()
            .iter()
            .position(|item| matches!(item, LeftItem::Session(index) if *index == 1))
            .expect("the standalone agent needs a row")
    }

    /// A theme that will not load is a standing fact about the user's config,
    /// so it waits for them rather than for a timer.
    #[test]
    fn the_unloadable_theme_warning_holds_the_line() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.status.set_clear_after(WINDOW);
        let mut config = app.engine.config.clone();
        config.ui.theme = "no-such-theme-exists".to_string();
        app.apply_reloaded_config(config);

        let message = app
            .status
            .most_recent_tui()
            .map_or_default(|(_, message)| message);
        assert!(
            message.contains("could not be loaded"),
            "the theme warning must be on the line: {message}"
        );

        let now = Instant::now();
        let _ = app
            .status
            .tick(now + WINDOW * 4, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            app.status
                .most_recent_tui()
                .is_some_and(|(_, message)| message.contains("could not be loaded")),
            "it must survive the warning window"
        );
    }

    /// Both boot paths (a cold start and the resume after the web server hands
    /// the terminal back) seed their status line through `boot_status`, so this
    /// pins what both of them do.
    #[test]
    fn the_boot_status_holds_the_orientation_hint_past_every_window() {
        let t0 = Instant::now();
        let mut status = boot_status(
            WINDOW,
            LiveStatusKeys::default(),
            "Press ? for help.",
            None,
            None,
            None,
            None,
        );
        let _ = status.tick(t0 + WINDOW * 4, dux_core::statusline::BUSY_TIMEOUT);
        assert_eq!(
            status.message(),
            "Press ? for help.",
            "the pinned hint waits for the user's first action, not for a timer"
        );
    }

    #[test]
    fn the_boot_status_holds_an_unloadable_theme_warning_past_every_window() {
        let t0 = Instant::now();
        let mut status = boot_status(
            WINDOW,
            LiveStatusKeys::default(),
            "Press ? for help.",
            None,
            None,
            Some("Theme 'nope' could not be loaded.".to_string()),
            None,
        );
        let _ = status.tick(t0 + WINDOW * 4, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            status.message().contains("could not be loaded"),
            "a theme that will not load is still true tomorrow: {}",
            status.message()
        );
    }

    /// A log dux could not open says so on the line, with its path and the
    /// reason, and keeps saying it: it stays true until dux starts again.
    #[test]
    fn the_boot_status_holds_an_unopenable_log_warning_past_every_window() {
        let t0 = Instant::now();
        let mut status = boot_status(
            WINDOW,
            LiveStatusKeys::default(),
            "Press ? for help.",
            None,
            Some(
                "dux could not open its log at /read-only/dux.log: os error 13. It runs without \
                 logging; change [logging] path to somewhere dux can write, then start dux again."
                    .to_string(),
            ),
            None,
            None,
        );
        let _ = status.tick(t0 + WINDOW * 4, dux_core::statusline::BUSY_TIMEOUT);
        assert!(
            status.message().contains("could not open its log at"),
            "a log that will not open is still true tomorrow: {}",
            status.message()
        );
        assert!(status.message().contains("/read-only/dux.log"));
        assert!(status.message().contains("os error 13"));
    }

    /// A dux that started without its control socket says so on the line, and
    /// keeps saying it: it stays true until dux starts again.
    #[test]
    fn the_boot_status_holds_the_missing_control_socket_warning_past_every_window() {
        let t0 = Instant::now();
        let mut status = boot_status(
            WINDOW,
            LiveStatusKeys::default(),
            "Press ? for help.",
            None,
            None,
            None,
            Some("dux is running without its control socket: the path is too long.".to_string()),
        );
        let _ = status.tick(t0 + WINDOW * 4, dux_core::statusline::BUSY_TIMEOUT);
        assert_eq!(
            status.most_recent_tui().map(|(tone, _)| tone),
            Some(StatusTone::Warning)
        );
        assert!(
            status.message().contains("without its control socket"),
            "{}",
            status.message()
        );
    }

    /// The names the status on the line carries as chips, panicking when it
    /// carries none because it was flattened into a plain string.
    fn status_chip_names(app: &App, context: &str) -> Vec<String> {
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .unwrap_or_else(|| panic!("{context}: no status on the line"));
        let prose = status_text.prose().unwrap_or_else(|| {
            panic!(
                "{context}: status was built from a flattened string: {:?}",
                status_text.message()
            )
        });
        prose
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_warning_keeps_the_chips_of_the_sentence_it_is_handed() {
        let mut app = test_support::test_app(test_support::default_bindings());
        app.set_warning(dux_core::status_text!["Project ", q("demo"), " is gone."]);
        assert_eq!(status_chip_names(&app, "warning"), ["demo"]);

        let mut app = test_support::test_app(test_support::default_bindings());
        app.set_pinned_warning(dux_core::status_text!["Project ", q("demo"), " is gone."]);
        assert_eq!(status_chip_names(&app, "pinned warning"), ["demo"]);

        let mut app = test_support::test_app(test_support::default_bindings());
        app.set_ui_hint(dux_core::status_text!["Project ", q("demo"), " is gone."]);
        assert_eq!(status_chip_names(&app, "hint"), ["demo"]);

        let mut app = test_support::test_app(test_support::default_bindings());
        app.set_ui_hint_warning(dux_core::status_text!["Project ", q("demo"), " is gone."]);
        assert_eq!(status_chip_names(&app, "hint that warns"), ["demo"]);
    }

    /// A refresh of an agent in a worktree the person made, while its folder
    /// is not a worktree, says so in that kind's words: never "run git init",
    /// which would make it another repository.
    #[test]
    fn a_refused_refresh_of_a_persons_worktree_speaks_of_their_worktree() {
        let mut app = test_support::test_app(test_support::default_bindings());
        let id = app.engine.sessions[0].id.clone();
        let managed = app.engine.sessions[0]
            .workspace
            .as_managed()
            .unwrap()
            .clone();
        app.engine.sessions[0].workspace =
            dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
                project_id: managed.project_id,
                project_path: managed.project_path,
                source_branch: managed.source_branch,
                branch_name: managed.branch_name,
                initial_branch: managed.initial_branch,
                worktree_path: managed.worktree_path,
            });
        app.engine
            .folder_repo_statuses
            .insert(id, dux_core::git::FolderRepoStatus::NoRepo);

        app.refresh_changed_files_now();

        let said = app.status.text();
        assert!(said.contains("no longer a git worktree"), "{said}");
        assert!(!said.contains("git init"), "{said}");
    }

    /// A changed-files read names its agent, and the palette's unknown command
    /// names what was typed, as chips.
    #[test]
    fn changed_files_and_unknown_command_statuses_draw_names_as_chips() {
        // 1. A refresh refused: the agent's folder is not a repository.
        let mut app = test_support::test_app(test_support::default_bindings());
        let id = app.engine.sessions[0].id.clone();
        app.engine.sessions[0].workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen("/home/someone/notes".to_string()),
        );
        app.engine
            .folder_repo_statuses
            .insert(id, dux_core::git::FolderRepoStatus::NoRepo);
        let name = app.engine.sessions[0].display_label();
        app.refresh_changed_files_now();
        assert!(
            status_chip_names(&app, "refresh refusal").contains(&name),
            "{}",
            app.status.text()
        );

        // 2. A read that failed: the same agent is named.
        let mut app = test_support::test_app(test_support::default_bindings());
        let name = app.engine.sessions[0].display_label();
        let worktree = PathBuf::from("/tmp/changed-files-chip");
        *app.engine.watched_worktree.lock().unwrap() = Some(worktree.clone());
        app.pending_changed_files_refresh = Some(PendingChangedFilesRefresh {
            key: "changed-files-read:chip".to_string(),
            label: name.clone(),
            worktree: worktree.clone(),
            voice: ChangedFilesReadVoice::Spoken,
            announce_at: None,
        });
        app.apply_changed_files_refresh_outcome(&worktree, Some("boom".to_string()));
        assert!(
            status_chip_names(&app, "read failure").contains(&name),
            "{}",
            app.status.text()
        );

        // 3. A read that landed: the counts follow the same agent.
        let mut app = test_support::test_app(test_support::default_bindings());
        let name = app.engine.sessions[0].display_label();
        let worktree = PathBuf::from("/tmp/changed-files-chip");
        *app.engine.watched_worktree.lock().unwrap() = Some(worktree.clone());
        app.pending_changed_files_refresh = Some(PendingChangedFilesRefresh {
            key: "changed-files-read:chip".to_string(),
            label: name.clone(),
            worktree: worktree.clone(),
            voice: ChangedFilesReadVoice::Spoken,
            announce_at: None,
        });
        app.apply_changed_files_refresh_outcome(&worktree, None);
        assert!(
            status_chip_names(&app, "read landed").contains(&name),
            "{}",
            app.status.text()
        );

        // 4. A name the palette does not know.
        let mut app = test_support::test_app(test_support::default_bindings());
        app.execute_command("no-such-command").unwrap();
        assert!(
            status_chip_names(&app, "unknown command").contains(&"no-such-command".to_string()),
            "{}",
            app.status.text()
        );
    }

    /// A changed-files read and a diff computation name their agent or file
    /// while they are still working, as a chip.
    #[test]
    fn changed_files_and_diff_read_busy_statuses_draw_names_as_chips() {
        let worktree = tempfile::tempdir().unwrap().path().to_path_buf();

        // 1. The changed-files read's immediate spinner.
        let mut app = test_support::test_app(test_support::default_bindings());
        app.begin_changed_files_refresh(
            "read-busy:chip".to_string(),
            "feature".to_string(),
            worktree.clone(),
            ChangedFilesReadVoice::Spoken,
        );
        assert!(
            status_chip_names(&app, "read busy").contains(&"feature".to_string()),
            "{}",
            app.status.text()
        );
        app.pending_changed_files_refresh = None;

        // 2. The spinner a slow read raises later.
        let mut app = test_support::test_app(test_support::default_bindings());
        app.begin_changed_files_refresh(
            "read-busy:chip".to_string(),
            "feature".to_string(),
            worktree,
            ChangedFilesReadVoice::QuietUnlessSlow,
        );
        app.pending_changed_files_refresh
            .as_mut()
            .expect("the quiet read")
            .announce_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("an instant one second ago"),
        );
        app.announce_slow_changed_files_read(Instant::now());
        assert!(
            status_chip_names(&app, "late read busy").contains(&"feature".to_string()),
            "{}",
            app.status.text()
        );

        // 3. A diff computation's spinner.
        let mut app = test_support::test_app(test_support::default_bindings());
        let (_tx, rx) = mpsc::channel();
        app.pending_diff = Some(PendingDiff {
            key: crate::diff::DiffRequestKey {
                worktree_path: "/tmp/wt".to_string(),
                rel_path: "src/lib.rs".to_string(),
                source: crate::diff::DiffSource::Git,
                show_line_numbers: true,
                tab_width: 4,
                seq: 1,
            },
            rx,
            label: "src/lib.rs".to_string(),
            scroll: 0,
            announce_at: Some(
                Instant::now()
                    .checked_sub(Duration::from_secs(1))
                    .expect("an instant one second ago"),
            ),
        });
        app.announce_slow_diff(Instant::now());
        assert!(
            status_chip_names(&app, "diff busy").contains(&"src/lib.rs".to_string()),
            "{}",
            app.status.text()
        );
    }
}
