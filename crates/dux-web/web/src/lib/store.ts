import { useSyncExternalStore } from "react"
import { copyCommandAction, readCopyCommand } from "./copyCommand"
import { isNarrowComputerLayout } from "./shellLayout"
import { wsUrl } from "./apiBase"
import { isAuthInterruption } from "./apiFetch"
import {
  authPaused,
  getAuthPhase,
  initAuthGate,
  onAuthOpen,
  probeAfterDrop,
  refreshAuthStatus,
  authEpoch,
  reportOtherDux,
  sameDuxBeforeReconnect,
  subscribeAuth,
} from "./authGate"
import { noteBootInstance, noteReportedInstance, openedInstance } from "./duxInstance"
import {
  draftAfterRandomizeOff,
  generatedNameAfterEdit,
  isValidAgentName,
  sanitizeAgentName,
} from "./agentName"
import { cloneDirName, GITHUB_COM_ONLY } from "./cloneDirName"
import { type DiscardManyFailure, type DiscardManyStopped, git } from "./git"
import {
  type CreateProjectBody,
  type ProjectAddTaken,
  projectsApi,
  ProjectsApiError,
  type PatchProjectBody,
} from "./projectsApi"
import { type AttachedBlocker, AttachedError } from "./attached"
import {
  type HeardSettle,
  type StopProgramsAsk,
  readSettle,
  readStopProgramsAsk,
  settlesStopPrograms,
} from "./stopPrograms"
import {
  AttachedReplyError,
  RecordFailedError,
  ReplyError,
  errorNotice,
  isServerNoAnswer,
  spoken,
} from "./jsonRequest"
import {
  type Accepted,
  type FailureKind,
  REASON_KINDS,
  type Subject,
  isUnansweredReason,
} from "./reply"
import {
  type DeleteBranchAnswers,
  type ExistingBranchConflict,
  existingBranchConflict,
  type PullRequestChange,
  type PullRequestCloneOffer,
  type ReviewCopyOutlook,
  sessionsApi,
  SessionsApiError,
} from "./sessionsApi"

import { overlayShown, reorderById } from "./reorder"
import { sortedSessionIds, type SortKey } from "./sortSessions"
import { nextActiveSessionId, type FlatSortKey } from "./flatList"
import { isMobileViewport } from "@/hooks/use-mobile"
import { EventsSocket } from "./eventsSocket"
import type { ReconnectPlanEvent } from "./reconnectingSocket"
import { SETTING_TOPICS, allSettingDescriptors } from "./settingsDescriptors"
import type { SettingTopic, SettingValue } from "./settingsDescriptors"
import { paneMacroTargetFor } from "./paneMacroTarget"
import { deviceLabel } from "./deviceLabel"
import { notifyPtyOwner, resetPtyOwnerEpochs } from "./ptyOwnership"
import { takeoverRefusalForRows } from "./takeoverFlight"
import { macroPayloadBytes, savedMacrosEdit, type MacrosEdit } from "./macros"
import { unsavedChangesLabel } from "./unsavedChanges"
import { normalizeLeftover } from "./leftoverFolder"
import { reuseUnchangedFiles } from "./changedFiles"
import {
  discardConfirmation,
  discardReport,
  type DiscardEntryOutcome,
  type DiscardReport,
} from "./discardOutcome"
import {
  refreshAllExpandedFolders,
  refreshExpandedParents,
  setChangesReadErrorHandler,
} from "./changesExpansion"
import { isFolderRow } from "./changedFiles"
import { terminalsApi } from "./terminalsApi"
import { tabsApi } from "./tabsApi"
import { browseApi } from "./browseApi"
import {
  ConfigChangedError,
  SetChangedError,
  type Taken,
  configApi,
} from "./configApi"
import { setConnectionId } from "./connection"
import {
  fetchServerIdentity,
  serverChanged,
  type ServerIdentity,
} from "./buildApi"
import { reloadPage } from "./reloadPage"
import { setAppSocketGivenUp } from "./appSocketGiveUp"
import { noteServerRunProbe } from "./serverRun"
import {
  DIVIDER_STORAGE_KEYS,
  readStoredPanePercent,
  readStoredText,
  writeStoredPanePercent,
  writeStoredText,
} from "./paneDivider"
import { DEFAULT_SIDEBAR_WIDTH } from "./sidebarResize"
import {
  ChangesFetchAborted,
  fetchChanges,
  type SessionChangesResponse,
} from "./changesApi"
import {
  type Bootstrap,
  type PendingFirstLoad,
  type ReleaseNotesView,
  fetchBootstrap,
} from "./bootstrapApi"
import { firstLoadApi } from "./firstLoadApi"
import { providersApi } from "./providersApi"
import {
  buildSaveRequest,
  savedProvidersEdit,
  type ProvidersEdit,
} from "@/components/providersDraft"
import {
  dismissNotification,
  type Notice,
  notify,
  notifyError,
  notifyInfo,
  notifyStatus,
  notifySuccess,
  notifyWarning,
  setStatusClearSeconds,
} from "./notify"
import { formatRegularCount } from "./formatRegularCount"
import {
  chip,
  endProse,
  type Prose,
  type ProseName,
  type ProseSegment,
  prose,
  proseText,
  wireProse,
} from "./prose"
import {
  type ProjectSettingsSubject,
  projectSettingsSaved,
  projectSettingsUnchanged,
} from "./projectSettingsNotice"
import {
  type CloneProjectPr,
  foldFolderAnswer,
  looksLikeReviewCopy,
  reviewCopyAgreement,
  reviewCopyBlocksSubmit,
} from "./cloneProjectPr"
import { newAgentRequestTimeoutMs, publishConnectionTiming } from "./connectionTiming"
import { clearServerValidated, noteServerValidated } from "./serverValidated"
import { registerPageLifecycle } from "./pageLifecycle"
import { registerPageRevisit } from "./pageRevisit"
import { leftoverDeleteReport, worktreeDeleteReport } from "./worktreeDelete"
import { attentionCall, attentionCountForSurface } from "./attention"
import { applyAttentionFavicon } from "./favicon"
import { statusToastAllowed } from "./statusRouting"
import { resolveInstanceTitle } from "./instanceTitle"
import { tabPosition, tabTitle } from "./tabTitle"
import {
  agentRowKey,
  rowBlockFor,
  rowDriverDevice,
  rowWatchedFor,
  subscribePaneCovers,
  terminalRowKeyOf,
  type RowBlock,
} from "./paneCover"
import { isRowDriven } from "./rowDriven"
import {
  type RawWorkspace,
  type Spine,
  WorkspaceFetchError,
  fetchWorkspace,
  normalizeWorkspace,
  withClock,
} from "./workspaceApi"
import { noteServerClock } from "./serverClock"
import {
  type PendingSlotTab,
  type PendingTabOrder,
  sessionAsShown,
  isFirstTab,
  isSlotTabTarget,
  resolveFocusedTab,
  shouldRefireFocusPut,
  slotTabIdOf,
  slotTabTargetId,
  tabAfterClose,
  tabProseLabel,
} from "./agentTabs"
import {
  closingTabOf,
  closingTabsOf,
  closingTerminalOf,
  closingTerminalsOf,
  dockClosingTerminals,
  drawnAgentTabs,
  drawnDock,
  drawnRowTabs,
  rowClosingTerminals,
} from "./closing"
import {
  activateTab as editorActivateTabPure,
  closeTab as editorCloseTabPure,
  closeTabsUnderPath as editorCloseTabsUnderPathPure,
  emptyTabsState,
  hasAnyDirtyTab,
  openFile as editorOpenFilePure,
  pinTab as editorPinTabPure,
  renameTabPaths as editorRenameTabPathsPure,
  setTabDirty as editorSetTabDirtyPure,
  setTabMode as editorSetTabModePure,
} from "./editorTabs"
import type { EditorTabsState } from "./editorTabs"
import {
  agentRoot,
  editorRootForTarget,
  rootHasDiff,
  rootKey,
  sameRoot,
  type EditorRoot,
  type TerminalTarget,
} from "./editorRoot"
import {
  clearRootDrafts,
  pruneRootDrafts,
  syncBeforeUnloadGuard,
} from "./editorDrafts"
import { opensInViewer } from "./editorPreview"
import { newClientId } from "./uid"
import { assertNever } from "./assertNever"
import {
  matchOwner,
  ownerRefFromWire,
  ownerSessionId,
  sameOwner,
  type TerminalOwnerRef,
} from "./terminalOwner"
import {
  noteTerminalRow,
  noteTerminalRows,
  ownerHasTerminal,
  terminalRowOf,
  spineListsTerminal,
  terminalRowTabs,
  terminalsForOwner,
  terminalTitle,
} from "./terminals"
import {
  layoutOnStart,
  resolvePhoneView,
  resolveStackOpening,
  type ComputerLayout,
  type PhoneView,
} from "./layoutModel"
import { readStackMemory, writeStackMemory } from "./stackMemory"
import { agentStackModel } from "@/components/agentStackModel"
import { holdLayoutForGesture } from "./layoutGesture"
import { closeModals, onModalsChange, openModals, spendModals } from "./modalHistory"
import {
  clearTheaterMemory,
  readTheaterMemory,
  theaterMemoryKey,
  theaterRowKey,
  theaterSerializable,
  writeTheaterMemory,
} from "./theater"
import {
  canonicalEditorView,
  editorViewFromQuery,
  queryTheater,
  sameEditorView,
  splitRouteQuery,
  withRouteQuery,
  DEFAULT_EDITOR_VIEW,
  type EditorViewState,
} from "./routeQuery"
import type {
  BranchChoiceView,
  BranchWarningView,
  ClosingTerminalView,
  InspectKind,
  ChangedFileView,
  ConnState,
  DirEntryView,
  EventsServerMessage,
  MacroView,
  OperationView,
  ProjectShortcutListView,
  ProjectWorktreeEntryView,
  PersonsWorktreeView,
  LeftoverFolderView,
  PrKeyView,
  SessionView,
  StartupLogContent,
  StartupLogEntry,
  TerminalView,
} from "./types"
import {
  changesQuietReason,
  isPlainFolderChanges,
  sessionLabel,
  supportsBranchRename,
  workspaceProjectId,
} from "@/lib/agentWorkspace"
import { lastPageControl } from "@/lib/pageControl"
import { setEditorSurface } from "@/lib/pageSeat"
import {
  renameBlockedReason,
  renamePayload,
} from "@/lib/renameAgent"

export type { TerminalOwnerRef } from "./terminalOwner"

export type { EditorRoot } from "./editorRoot"

/** Currently streamed target: an agent tab or a companion terminal. */
export type SelectedTarget =
  // `tabId` drives the PTY and per-tab UI; `sessionId` drives session-scoped UI.
  | { kind: "agent"; sessionId: string; tabId: string }
  | TerminalTarget

/** Active screen in the mobile shell; ignored on desktop. */
export type MobileScreen = "home" | "terminal" | "changes"

/** URL target that could not be resolved in the current workspace. */
export type RouteNotFound =
  | { kind: "agent"; sessionId: string }
  | { kind: "terminal"; terminalId: string; owner: TerminalOwnerRef }

/** Which of the two first-load screens the dialog is showing. */
export type FirstLoadScreen = "welcome" | "whats_new"

/** Mirrors `dux_core::startup::StartupCommandLogScope`. */
export type StartupLogsScope = "agent" | "project"

/** How a read failed: missing subject, passing failure, or hard error. */
export type ReadErrorKind = "missing" | "retryable" | "failed"

/** State for the welcome / what's-new dialog. */
export interface FirstLoadDialogState {
  screen: FirstLoadScreen
  /** True for the server-offered launch screen (closing dismisses it in SQLite);
   *  false for on-demand opens. */
  automatic: boolean
  /** Release notes for the what's-new screen; null while loading or on welcome. */
  notes: ReleaseNotesView | null
  /** True during an on-demand notes fetch (automatic screens arrive preloaded). */
  loading: boolean
  /** Error from a failed on-demand fetch, shown in place of the body. */
  error: Notice | null
  /** Classifies `error` so missing release notes differ from passing failures. */
  errorKind?: ReadErrorKind | null
}

/** Dispatch target for the agent-creation dialog. */
export type CreateAgentTarget =
  | { kind: "new"; projectId: string }
  | { kind: "fork"; sessionId: string }
  // `projectId: null` opens the reference-first flow where the server resolves the project.
  | { kind: "pr"; projectId: string | null }

/** Server review-copy warning and user confirmation state for a PR create. */
export interface ReviewCopyAsk {
  warned: string
  warning: Prose
  agreed: boolean
}

/** File pending discard confirmation; `untracked` is a UI hint re-validated by the server. */
export interface DiscardTarget {
  sessionId: string
  path: string
  untracked: boolean
  // Snapshot at dialog open; the dialog closes if the live row's kind changes.
  row: ChangedFileView
}

/** Where an in-flight create will land, used to focus the new session when it appears. */
export type CreateFocusScope =
  | { kind: "project"; projectId: string }
  | { kind: "standalone" }
  // Matched via the clone operation record rather than request fields; lives until the op finishes.
  | {
      kind: "clone"
      request: number
      opId: string | null
      created: string[]
      finished: boolean
    }

/** The clone dialog's form. Null while the dialog is closed. */
export interface CloneProjectForm {
  /** Opening generation used to ignore replies from earlier opens. */
  openId: number
  url: string
  path: string
  /** Once true, editing the URL no longer updates the destination path. */
  pathEdited: boolean
  /** The folder the destination defaults into, once the server has answered. */
  startFolder: string | null
  name: string
  randomize: boolean
  generatedName: string | null
  namePending: boolean
  submitting: boolean
  /** The sentence a refused submit came back with, with its names as chips
   * when dux sent them. */
  error: Notice | null
  /** Present when cloning a PR's repository; the server supplies the URL. */
  pr: CloneProjectPr | null
}

/** Per-session changed-files state; `rev` is monotonic per session and `error` refetches on any event. */
export type ChangesPhase = "idle" | "loading" | "loaded" | "error"
export type ChangesErrorKind = "error" | "refused" | "in-the-way" | "fault"

export interface ChangesSlice {
  sessionId: string | null
  phase: ChangesPhase
  rev: number
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
  error: Notice | null
  errorKind?: ChangesErrorKind | null
}

export type ChangeBaseBranchListing =
  | { kind: "loading" }
  | {
      kind: "loaded"
      branches: BranchChoiceView[]
      fetched: boolean
      fetchError: string | null
    }
  | { kind: "failed"; message: Notice }

/** External store backed by `/ws/events` and REST `/api/v1/*`; PTY streams live on per-pane `PtySocket`s. */
/** What a force-stop confirmation stops: one closing terminal, every closing
 * tab of a terminal row with no open tab left, or one closing agent tab. */
export type ForceStopClosingTarget =
  | { kind: "terminal"; terminalId: string }
  | {
      kind: "row"
      rowId: string
      /** The row's tabs, open and closing, when its confirmation opened, which
       * `openForceStopClosing` notes: the dialog closes once they change. */
      rowTabs?: readonly string[]
    }
  | { kind: "tab"; sessionId: string; tabId: string }

export interface DuxState {
  // Workspace snapshot (projects, sessions, sidebar order); null until first load.
  spine: Spine | null
  // Server error from the initial workspace read while `spine` is still null.
  workspaceError: Notice | null
  // Config-derived bootstrap document; refetched on `config.changed`, null until first load.
  bootstrap: Bootstrap | null
  // Set synchronously when boot runs.
  booted: boolean
  conn: ConnState
  // Sticky disconnect flag for OfflineOverlay: latches on drop and clears on open
  // (false during initial connect).
  offline: boolean
  // Current events-socket reconnect status published by EventsSocket.
  reconnectPlan: ReconnectPlanEvent | null
  selectedTarget: SelectedTarget | null
  // Focused pane fills the viewport with dux chrome hidden; persisted per pane and
  // cleared on ownership loss.
  theater: boolean
  // Pre-theater desktop layout to restore on exit; null when off or booted straight into theater.
  theaterLayout: TheaterLayoutSnapshot | null
  // Owning session of `selectedTarget`, stored to keep snapshots referentially stable.
  selectedSessionId: string | null
  // Bumped on reconnect so the focused TerminalPane remounts and resubscribes.
  terminalEpoch: number
  // Per-target compose drafts (agent tab or terminal id), kept here across TerminalPane remounts.
  composeDrafts: Record<string, string>
  commitTarget: string | null
  commitDraft: string
  // Uncommitted commit-dialog drafts per agent id, cleared on commit or removal.
  commitDrafts: Record<string, string>
  deleteTarget: string | null
  deleteTerminalTarget: string | null
  deleteTerminalRowTarget: string | null
  closeTabTarget: { sessionId: string; tabId: string } | null
  stopTabTarget: { sessionId: string; tabId: string } | null
  // Polite detach confirmation target (keeps the tab and agent, unlike closeTabTarget).
  stopAgentTarget: string | null
  // Forced stop confirmation target (raised from Task Manager).
  forceStopAgentTarget: string | null
  // A closing terminal, closing terminal row or closing tab whose force-stop is being confirmed.
  forceStopClosingTarget: ForceStopClosingTarget | null
  recreateWorkingCopyTarget: string | null
  // Session ids with a tab-create request in flight, preventing duplicate spawns.
  createTabInFlight: string[]
  // Terminal rows with a new-tab request in flight, preventing duplicate spawns.
  addRowTabInFlight: string[]
  // Dormant tab ids whose start was accepted by the server, bridging the gap until the next spine.
  startedDormantTabs: string[]
  // First tab that exited cleanly while in view, held idle until started or navigated away.
  endedInViewTab: string | null
  discardTarget: DiscardTarget | null
  globalEnvOpen: boolean
  // Stale-save tracking for global env (version, conflict notice, reseed epoch).
  globalEnvVersion: string | null
  globalEnvConflict: string | null
  globalEnvEpoch: number
  // Opening generation, ignoring refusals from earlier opens.
  globalEnvSession: number
  // A save of this opening is out and dux has not answered it.
  globalEnvSaving: boolean
  // Why this opening's last save was not made, in dux's words when it gave them.
  globalEnvRefusal: Notice | null
  projectSettingsTarget: string | null
  // Session id whose project startup-command or env editor is open (resolved to its project).
  agentStartupCommandTarget: string | null
  agentEnvTarget: string | null
  // Startup-log viewer target: session id in "agent" scope or project id in "project" scope.
  startupLogsScope: StartupLogsScope
  startupLogsTarget: string | null
  startupLogsEntries: StartupLogEntry[]
  startupLogsSelected: StartupLogContent | null
  startupLogsLoading: boolean
  startupLogsError: Notice | null
  startupLogsErrorKind: ReadErrorKind | null
  // Log filename whose content fetch failed, or null when the listing failed.
  startupLogsFailedName: string | null
  projectInfoTarget: string | null
  agentInfoTarget: string | null
  heldBackTarget: string | null
  forceReconnectTarget: string | null
  // Retry payload after the server refused an unconfirmed create on an existing branch.
  existingBranchTarget: {
    projectId: string
    name: string
    copyChanges: boolean | undefined
    location: "local" | "remote"
  } | null
  addProjectOpen: boolean
  /** Adds the add-project dialog has sent, counted as each is sent. */
  projectAddsSent: number
  /** The project made by the latest of those adds that named one, and the
   * count of that add; null until an add names one. */
  projectAddMade: { add: number; id: string } | null
  cloneProject: CloneProjectForm | null
  // Shares the `browse*` fields with the add-project picker.
  standaloneAgentPickerOpen: boolean
  // Project folder shortcuts for the standalone picker; null while loading, empty on error.
  standaloneProjectShortcuts: ProjectShortcutListView | null
  // Header-hint intent for the add-project picker; cleared on close.
  addProjectIntent: "add" | "init"
  browsePath: string
  browseEntries: DirEntryView[]
  browseLoading: boolean
  // Add-project path preflight keyed by path so stale replies are ignored; null when none selected.
  projectPathInspection: {
    path: string
    // Defaults to "repo" while loading or on error so no init/blocked UI flashes early.
    kind: InspectKind
    // Enclosing repo root for "repo_subdir"; null inside git's internal directory.
    repoRoot: string | null
    // Starter-.gitignore candidates found in a "plain" folder.
    gitignoreCandidates: string[]
    currentBranch: string | null
    warning: BranchWarningView | null
    // False for an unborn HEAD; defaults to true while loading or on error.
    hasCommits: boolean
    error: Notice | null
    loading: boolean
  } | null
  removeProjectTarget: string | null
  // Cascade-delete target (`delete_worktrees=true`), distinct from `removeProjectTarget`.
  deleteProjectTarget: string | null
  checkoutDefaultBranchTarget: string | null
  changeBaseBranchTarget: string | null
  changeBaseBranchListing: ChangeBaseBranchListing
  projectsDialogOpen: boolean
  attachWorktreeTarget: string | null
  attachWorktreeEntries: ProjectWorktreeEntryView[]
  // Leftover folders from incomplete worktree deletes, filled alongside entries.
  attachWorktreeLeftovers: LeftoverFolderView[]
  // The project's worktrees the person made, filled alongside entries.
  attachWorktreePersons: PersonsWorktreeView[]
  // The worktrees dux cannot tell who made that it does not remove, filled alongside entries.
  attachWorktreeUnknown: PersonsWorktreeView[]
  attachWorktreeLoading: boolean
  attachWorktreeError: Notice | null
  // True when opened from the project picker, enabling the Back control.
  attachWorktreeFromPicker: boolean
  deleteWorktreeTarget: { projectId: string; entry: ProjectWorktreeEntryView } | null
  deleteLeftoverTarget: { projectId: string; folder: LeftoverFolderView } | null
  // The question a worktree kept for the programs in it puts, while it is open.
  stopProgramsAsk: StopProgramsAsk | null
  // True from the press of "Stop and delete" until the stop's final lands.
  stopProgramsBusy: boolean
  // Worktree counts per project id for picker labels; null until loaded.
  projectWorktreeCounts: Record<string, number> | null
  createAgentTarget: CreateAgentTarget | null
  renameTarget: string | null
  renameDraft: string
  renameBranch: boolean
  // Guards against concurrent rename requests to the server.
  renamePending: boolean
  // Session pending a provider swap, applied on next launch.
  changeProviderTarget: string | null
  attachPullRequestTarget: string | null
  attachPullRequestDraft: string
  pullRequestsTarget: string | null
  // `createAgentGeneratedName` tracks the last server-generated name until the user edits away.
  createAgentDraft: string
  createAgentRandomize: boolean
  // Seeded from config default on open; surfaced in "new" mode only.
  createAgentCopyChanges: boolean
  // Shown beside a ticked copy box: the agent would start from the local
  // branch, behind origin, so the changes can be copied. Read when the dialog opens.
  createAgentCopyWarning: Prose | null
  // How many files the project checkout has uncommitted, for the copy box; null until read.
  createAgentUncommittedFiles: number | null
  createAgentGeneratedName: string | null
  // Unsanitized PR reference (URL, `#123`, or `123`) for "pr" mode.
  createAgentPrInput: string
  // Explicit in-flight flag for name generation so an empty draft is not mistaken for pending.
  createAgentNamePending: boolean
  createAgentReviewCopy: ReviewCopyAsk | null
  taskManagerOpen: boolean
  stopAllOpen: boolean
  configEditorOpen: boolean
  configEditorContent: string
  configEditorLoading: boolean
  configEditorError: Notice | null
  // Read version token sent back on save for conflict detection.
  configEditorToken: string | null
  // Server conflict notice when the file changed on disk since read.
  configEditorConflict: string | null
  // A write of this opening is out and dux has not answered it.
  configEditorSaving: boolean
  customizeWebappOpen: boolean
  // Initial topic on open, or null for the first topic.
  customizeWebappTopic: SettingTopic | null
  // Unsaved edits preserved across Back navigation, keyed by config key.
  customizeWebappDraft: PreferencesDraft | null
  // Bumped on each open to remount the form fresh.
  customizeWebappEpoch: number
  firstLoad: FirstLoadDialogState | null
  // Session-local guard so a stale `config.changed` refetch does not reopen a dismissed launch screen.
  firstLoadDismissed: boolean
  // Null `macrosDraft` while closed or awaiting bootstrap.
  macrosDialogOpen: boolean
  macrosDraft: MacrosEdit | null
  macrosConflict: string | null
  // Bumped when reseeded under an open dialog to remount the editor.
  macrosDraftEpoch: number
  // Opening generation, matching `globalEnvSession`.
  macrosEditSession: number
  // A save of this opening is out and dux has not answered it.
  macrosSaving: boolean
  // Why this opening's last save was not made, in dux's words when it gave them.
  macrosRefusal: Notice | null
  providersDialogOpen: boolean
  providersLoading: boolean
  providersReloading: boolean
  providersLoadError: string | null
  providersSaving: boolean
  providersDraft: ProvidersEdit | null
  providersConflict: string | null
  providersDrivenRefusal: string | Prose | null
  providersDraftEpoch: number
  // Derived from the route; ignored on desktop.
  mobileScreen: MobileScreen
  routeNotFound: RouteNotFound | null
  // Optimistic global session order until confirmed by the spine.
  pendingAgentOrder: string[] | null
  // Optimistic global terminal order until confirmed by the spine.
  pendingTerminalOrder: string[] | null
  // Per-session computer layout; cleared on arrival so each open resolves afresh.
  stackLayouts: Record<string, ComputerLayout>
  // Front dock terminal per session, mirrored to stack memory.
  stackTerminals: Record<string, string>
  // The provider tab this page last showed on top of each agent's stack.
  stackTabs: Record<string, string>
  // Optimistic list placement per terminal id (preceding agent id, or null for top).
  pendingTerminalPlacement: Record<string, string | null>
  // Optimistic tab order per terminal row id until confirmed by the spine.
  pendingRowTabOrder: Record<string, PendingRowTabOrder>
  // Optimistic tab order per session id until confirmed by the spine.
  pendingTabOrder: Record<string, PendingTabOrder>
  // Optimistic slot-tab promotion after a close, retired once the closed tab leaves the spine.
  pendingSlotTab: Record<string, PendingSlotTab>
  // Tracks an in-flight create by pre-submit session ids so only this client focuses the new agent;
  // expires after `CREATE_FOCUS_TTL_MS`.
  pendingCreateFocus: {
    knownIds: string[]
    scope: CreateFocusScope
    armedAt: number
  } | null
  // Explicit project expand/collapse overrides; absent entries default to open when non-empty.
  projectOpen: Record<string, boolean>
  // Optimistic override for `bootstrap.agent_sort`; null follows config.
  agentSort: FlatSortKey | null
  agentSearch: string
  newLauncherOpen: boolean
  newLauncherStep: "list" | "pick-agent"
  newAgentPickerOpen: boolean
  newAgentPickerIntent: "new" | "from_pr" | "from_worktree"
  // Restricts the picker to specific project ids when a PR reference matches multiple checkouts.
  newAgentPickerOnlyIds: string[] | null
  // PR reference carried across the project picker when disambiguating.
  pendingPrReference: string | null
  createAgentPrResolving: boolean
  createAgentSubmitting: boolean
  // Why dux did not make the agent the open form asked for, in its words.
  createAgentRefusal: Notice | null
  // Client-side validation error for the PR reference input.
  createAgentPrError: string | null
  // Generation of the active PR resolve request, used to drop stale replies.
  createAgentPrRequestId: number | null
  // Expanded desktop sidebar state; controlled here so theater mode can freeze it.
  sidebarOpen: boolean
  sidebarWidth: string
  // Optimistic override for `bootstrap.show_changes_pane`; null follows config.
  changesPaneOverride: boolean | null
  // Page-local Changes pane toggle for narrow desktop windows; never persisted.
  changesPaneNarrowShown: boolean
  // Current Changes panel width (0..100) reported by layout changes to align the header spacer.
  changesPanePercent: number
  // Optimistic override for `bootstrap.mobile_accessory_bar`; null follows config.
  mobileAccessoryBarOverride: boolean | null
  // Live ownership verdicts from mounted TerminalPanes, overriding the spine while the socket lives.
  ptyOwnership: Record<string, "mine" | "elsewhere">
  // Open PTY-socket connection ids belonging to this client (distinct from the events-socket id).
  ownPtyConnIds: Record<string, true>
  // One-shot mount seed for the open editor overlay; null when closed.
  editorTarget: {
    root: EditorRoot
    initialPath: string | null
    initialMode: EditorViewMode
  } | null
  // Live editor position (root, active tab mode/path) serialized into the URL; null when closed.
  editorRoute: {
    root: EditorRoot
    mode: EditorViewMode
    path: string | null
    // Canonical view state; `line` and `top` are one-shot arrival coordinates cleared on jump.
    view?: EditorViewState
  } | null
  // True in standalone-editor tabs so `EditorOverlay` stays unmounted.
  standaloneEditor: boolean
  // Per-root editor tab metadata keyed by `rootKey` (agent and terminal ids share no namespace).
  editorTabs: Record<string, EditorTabsState>
  // Incremented on file opens/focuses so mobile hides its explorer even on preview-tab reuse.
  editorFileOpens: number
  // Dirty editor tab pending close confirmation; clean tabs close immediately.
  editorCloseTabTarget: { root: EditorRoot; tabId: string } | null
  // Standalone editor root that vanished while dirty, kept open so the user can copy text out.
  editorTargetGone: EditorRoot | null
  changes: ChangesSlice
}

/** Editor view mode: editable buffer or read-only HEAD diff. */
export type EditorViewMode = "file" | "diff"

// False only during Node-side static figure rendering where browser globals do not exist.
const hasBrowser = typeof window !== "undefined"

const SIDEBAR_WIDTH_KEY = DIVIDER_STORAGE_KEYS.sidebarWidth

/** Initial Changes pane width percentage shared by the panel and header spacer. */
export const CHANGES_PANE_DEFAULT_PERCENT = 26
export const CHANGES_PANE_MIN_PERCENT = 14

export const TERMINAL_PANE_MIN_PERCENT = 30
export const CHANGES_PANE_MAX_PERCENT = 100 - TERMINAL_PANE_MIN_PERCENT

/** Reads the persisted Changes pane width live so unmounting and remounting preserves drags. */
export function changesPaneMountPercent(): number {
  if (!hasBrowser) return CHANGES_PANE_DEFAULT_PERCENT
  return readStoredPanePercent(
    DIVIDER_STORAGE_KEYS.changesPanePercent,
    CHANGES_PANE_DEFAULT_PERCENT,
    CHANGES_PANE_MIN_PERCENT,
    CHANGES_PANE_MAX_PERCENT,
  )
}

// Cookie name and max-age matching shadcn's sidebar primitive.
const SIDEBAR_OPEN_COOKIE = "sidebar_state"
const SIDEBAR_OPEN_COOKIE_MAX_AGE = 60 * 60 * 24 * 7
export const SIDEBAR_DEFAULT_OPEN = true

function loadSidebarOpen(): boolean {
  try {
    if (typeof document === "undefined") return SIDEBAR_DEFAULT_OPEN
    const jar = document.cookie ?? ""
    for (const part of jar.split(";")) {
      const [name, ...rest] = part.split("=")
      if (name.trim() !== SIDEBAR_OPEN_COOKIE) continue
      const value = rest.join("=").trim()
      if (value === "true") return true
      if (value === "false") return false
      return SIDEBAR_DEFAULT_OPEN
    }
  } catch {
    // Cookies refused, so the sidebar opens on its default.
  }
  return SIDEBAR_DEFAULT_OPEN
}

function persistSidebarOpen(open: boolean): void {
  try {
    if (typeof document === "undefined") return
    document.cookie = `${SIDEBAR_OPEN_COOKIE}=${open}; path=/; max-age=${SIDEBAR_OPEN_COOKIE_MAX_AGE}`
  } catch {
    // Refused. The live state still works for the life of the page.
  }
}

function loadSidebarWidth(): string {
  if (!hasBrowser) return DEFAULT_SIDEBAR_WIDTH
  return readStoredText(SIDEBAR_WIDTH_KEY) || DEFAULT_SIDEBAR_WIDTH
}

/** Sidebar width captured at page load, restored on divider double-click. */
export const SIDEBAR_INITIAL_WIDTH = loadSidebarWidth()

// Clear retired preference key so future features cannot misread it.
if (hasBrowser) localStorage.removeItem("dux:show-diff-line-numbers")

function changesTopic(sessionId: string): string {
  return `session:${sessionId}:changes`
}

function emptyChanges(): ChangesSlice {
  return {
    sessionId: null,
    phase: "idle",
    rev: 0,
    staged: [],
    unstaged: [],
    error: null,
    errorKind: null,
  }
}

// Starts at rev 0 so the first server response (rev >= 1) applies.
function loadingChanges(sessionId: string): ChangesSlice {
  return {
    sessionId,
    phase: "loading",
    rev: 0,
    staged: [],
    unstaged: [],
    error: null,
    errorKind: null,
  }
}

// Whether this tab booted on the standalone editor's whole-tab address. The
// shell choice must settle at module init, or the ordinary shell flashes and
// opens its sockets first, so this calls `parseStandaloneEditorRoute`, which is
// hoisted and does not read the route constants below. Its strictness is the
// point: a malformed tail boots the normal shell and takes the ordinary
// route-correction path rather than marooning the tab on an empty one.
function bootIsStandaloneEditor(): boolean {
  if (typeof location === "undefined") return false
  return parseStandaloneEditorRoute(splitRouteQuery(location.hash ?? "").hash) !== null
}

// Whether this tab booted on a theater address, so the first painted layout is
// already the theater one. The flag otherwise commits with the selection, which
// is too late: the chrome would collapse as a transition under a mounting pane,
// and the terminal would fit, parse its replay, and re-grid at two geometries.
//
// Deliberately looser than `parseRoute`, which cannot run at module init
// because it reads route constants declared below. A hand-made address that
// gets past this costs a moment of hidden chrome and nothing else, since route
// resolution commits the honest value for the position it lands on.
function bootIsTheater(): boolean {
  if (typeof location === "undefined") return false
  const { hash, params } = splitRouteQuery(location.hash ?? "")
  return queryTheater(params) && hash !== "" && hash !== "#"
}

let state: DuxState = {
  spine: null,
  workspaceError: null,
  bootstrap: null,
  booted: false,
  conn: "connecting",
  offline: false,
  reconnectPlan: null,
  selectedTarget: null,
  theater: bootIsTheater(),
  selectedSessionId: null,
  terminalEpoch: 0,
  composeDrafts: {},
  commitTarget: null,
  commitDraft: "",
  commitDrafts: {},
  deleteTarget: null,
  deleteTerminalTarget: null,
  deleteTerminalRowTarget: null,
  closeTabTarget: null,
  stopTabTarget: null,
  stopAgentTarget: null,
  recreateWorkingCopyTarget: null,
  forceStopAgentTarget: null,
  forceStopClosingTarget: null,
  createTabInFlight: [],
  addRowTabInFlight: [],
  startedDormantTabs: [],
  endedInViewTab: null,
  discardTarget: null,
  globalEnvOpen: false,
  globalEnvVersion: null,
  globalEnvConflict: null,
  globalEnvEpoch: 0,
  globalEnvSession: 0,
  globalEnvSaving: false,
  globalEnvRefusal: null,
  projectSettingsTarget: null,
  agentStartupCommandTarget: null,
  agentEnvTarget: null,
  startupLogsScope: "agent",
  startupLogsTarget: null,
  startupLogsEntries: [],
  startupLogsSelected: null,
  startupLogsLoading: false,
  startupLogsError: null,
  startupLogsErrorKind: null,
  startupLogsFailedName: null,
  projectInfoTarget: null,
  agentInfoTarget: null,
  heldBackTarget: null,
  forceReconnectTarget: null,
  existingBranchTarget: null,
  addProjectOpen: false,
  projectAddsSent: 0,
  projectAddMade: null,
  cloneProject: null,
  standaloneAgentPickerOpen: false,
  standaloneProjectShortcuts: null,
  addProjectIntent: "add",
  browsePath: "",
  browseEntries: [],
  browseLoading: false,
  projectPathInspection: null,
  removeProjectTarget: null,
  deleteProjectTarget: null,
  checkoutDefaultBranchTarget: null,
  changeBaseBranchTarget: null,
  changeBaseBranchListing: { kind: "loading" },
  projectsDialogOpen: false,
  attachWorktreeTarget: null,
  attachWorktreeEntries: [],
  attachWorktreeLeftovers: [],
  attachWorktreePersons: [],
  attachWorktreeUnknown: [],
  attachWorktreeLoading: false,
  attachWorktreeError: null,
  attachWorktreeFromPicker: false,
  deleteWorktreeTarget: null,
  deleteLeftoverTarget: null,
  stopProgramsAsk: null,
  stopProgramsBusy: false,
  projectWorktreeCounts: null,
  createAgentTarget: null,
  renameTarget: null,
  renameDraft: "",
  renameBranch: false,
  renamePending: false,
  changeProviderTarget: null,
  attachPullRequestTarget: null,
  attachPullRequestDraft: "",
  pullRequestsTarget: null,
  createAgentDraft: "",
  createAgentRandomize: false,
  createAgentCopyChanges: false,
  createAgentCopyWarning: null,
  createAgentUncommittedFiles: null,
  createAgentGeneratedName: null,
  createAgentNamePending: false,
  createAgentPrInput: "",
  taskManagerOpen: false,
  stopAllOpen: false,
  configEditorOpen: false,
  configEditorContent: "",
  configEditorLoading: false,
  configEditorError: null,
  configEditorToken: null,
  configEditorConflict: null,
  configEditorSaving: false,
  customizeWebappOpen: false,
  customizeWebappTopic: null,
  customizeWebappDraft: null,
  customizeWebappEpoch: 0,
  firstLoad: null,
  firstLoadDismissed: false,
  macrosDialogOpen: false,
  macrosDraft: null,
  macrosConflict: null,
  macrosDraftEpoch: 0,
  macrosEditSession: 0,
  macrosSaving: false,
  macrosRefusal: null,
  providersDialogOpen: false,
  providersLoading: false,
  providersReloading: false,
  providersLoadError: null,
  providersSaving: false,
  providersDraft: null,
  providersConflict: null,
  providersDrivenRefusal: null,
  providersDraftEpoch: 0,
  mobileScreen: "home",
  routeNotFound: null,
  pendingAgentOrder: null,
  pendingTerminalOrder: null,
  stackLayouts: {},
  stackTerminals: {},
  stackTabs: {},
  pendingTerminalPlacement: {},
  pendingRowTabOrder: {},
  pendingTabOrder: {},
  pendingSlotTab: {},
  pendingCreateFocus: null,
  projectOpen: {},
  agentSort: null,
  agentSearch: "",
  newLauncherOpen: false,
  newLauncherStep: "list",
  newAgentPickerOpen: false,
  newAgentPickerIntent: "new",
  newAgentPickerOnlyIds: null,
  pendingPrReference: null,
  createAgentPrResolving: false,
  createAgentSubmitting: false,
  createAgentRefusal: null,
  createAgentPrError: null,
  createAgentReviewCopy: null,
  createAgentPrRequestId: null,
  sidebarOpen: loadSidebarOpen(),
  sidebarWidth: SIDEBAR_INITIAL_WIDTH,
  theaterLayout: null,
  changesPaneOverride: null,
  changesPaneNarrowShown: false,
  changesPanePercent: changesPaneMountPercent(),
  mobileAccessoryBarOverride: null,
  ptyOwnership: {},
  ownPtyConnIds: {},
  editorTarget: null,
  editorRoute: null,
  standaloneEditor: bootIsStandaloneEditor(),
  editorTabs: {},
  editorFileOpens: 0,
  editorCloseTabTarget: null,
  editorTargetGone: null,
  changes: emptyChanges(),
}
setEditorSurface(state.standaloneEditor)

const listeners = new Set<() => void>()

function emit(): void {
  for (const listener of listeners) listener()
}

// Derives `mobileScreen` and clears `routeNotFound` on target changes unless explicitly set.
function setState(
  patch: Partial<DuxState>,
  opts?: { syncChanges?: boolean },
): void {
  const next = { ...state, ...patch }
  if (next.standaloneEditor !== state.standaloneEditor) {
    setEditorSurface(next.standaloneEditor)
  }
  // Forget cached stack layout on arrival so the opening rule decides afresh.
  const arriving = patch.selectedSessionId
  if (
    arriving != null &&
    arriving !== state.selectedSessionId &&
    !("stackLayouts" in patch) &&
    arriving in next.stackLayouts
  ) {
    const { [arriving]: _forgotten, ...rest } = next.stackLayouts
    next.stackLayouts = rest
  }
  if ("selectedTarget" in patch) {
    if (!("mobileScreen" in patch)) {
      next.mobileScreen = patch.selectedTarget ? "terminal" : "home"
    }
    if (!("routeNotFound" in patch)) next.routeNotFound = null
    const target = patch.selectedTarget
    // Keep `endedInViewTab` while moving within the same agent unless explicitly cleared.
    const sameAgent =
      target != null &&
      state.selectedSessionId !== null &&
      (target.kind === "agent"
        ? target.sessionId === state.selectedSessionId
        : target.owner.kind === "session" && target.owner.sessionId === state.selectedSessionId)
    if (!("endedInViewTab" in patch) && !sameAgent) {
      next.endedInViewTab = null
    }
    // Remember the front provider tab across dock focus and reloads.
    if (target?.kind === "agent" && state.stackTabs[target.sessionId] !== target.tabId) {
      next.stackTabs = { ...next.stackTabs, [target.sessionId]: target.tabId }
      writeStackMemory(target.sessionId, { tab: target.tabId })
    }
    if (target != null && isMobileViewport()) rememberPhoneView(target)
  }
  const held = heldFirstTab(next)
  if (held !== null && next.endedInViewTab !== held) next.endedInViewTab = held
  if (
    opts?.syncChanges !== false &&
    next.changes.phase !== "idle" &&
    !shouldWatchChanges(next, next.selectedSessionId) &&
    !shouldKeepHiddenChanges(next)
  ) {
    next.changes = emptyChanges()
  }
  state = next
  emit()
  refreshTabTitle()
  if (opts?.syncChanges !== false) syncChangesSubscription()
}

function rememberPhoneView(target: SelectedTarget): void {
  const sessionId = target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
  if (sessionId === null) return
  const view: PhoneView = target.kind === "agent" ? "agent" : "terminals"
  if (readStackMemory(sessionId).view !== view) writeStackMemory(sessionId, { view })
}

// Holds a dormant first tab idle while one of its agent's terminals is running
// so view or workspace changes do not auto-start it.
function heldFirstTab(s: DuxState): string | null {
  const sessionId = s.selectedSessionId
  if (sessionId === null || s.spine === null) return null
  const session = s.spine.sessions.find((x) => x.id === sessionId)
  if (session === undefined) return null
  const slot = slotTabIdOf(sessionId, session, s.pendingSlotTab)
  const tab = session.tabs.find((t) => t.id === slot)
  if (slot === undefined || tab === undefined || tab.has_live_process) return null
  if (s.startedDormantTabs.includes(slot)) return null
  const terminalRunning =
    terminalsForOwner(s.spine.terminals, { kind: "session", sessionId }).length > 0
  return terminalRunning ? slot : null
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

/** External-store snapshot accessor for `useSyncExternalStore` and unit tests. */
export function getSnapshot(): DuxState {
  return state
}

/** Seeds store state directly for static renders without sockets or fetches. */
export function seedStaticSnapshot(patch: Partial<DuxState>): void {
  setState(patch, { syncChanges: false })
}

// Placeholder URL off-browser where `boot()` is skipped.
const eventsSocketUrl = hasBrowser ? wsUrl("/ws/events") : "ws://localhost/ws/events"

/** Shared `/ws/events` socket for resource events and control frames; connected on boot. */
export const eventsSocket = new EventsSocket(eventsSocketUrl, {
  preflight: sameDuxBeforeReconnect,
})

eventsSocket.subscribe(["sessions", "projects", "config"])

// Park/reopen the app socket across pagehide, freeze, and bfcache resume.
registerPageLifecycle(eventsSocket)
if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
  document.addEventListener("visibilitychange", syncChangesSubscription)
}
registerPageRevisit(refreshChangesOnRevisit)

function handleStatusEvent(event: EventsServerMessage): void {
  if (event.tone === "error") setState({ ...clearPendingClientIntent() })
  if (event.key && event.tone !== "busy") stopProgramsEnded(event.key)
  if (event.key?.startsWith(TAB_LAUNCH_KEY_PREFIX) && isFailureTone(event.tone)) {
    noteTabLaunchFailed(event.key)
  }
  if (!statusToastAllowed(event.scope, state.standaloneEditor)) return
  // A worktree kept for the programs in it asks; the toast still says why.
  const stopPrograms = readStopProgramsAsk(event.ask)
  if (stopPrograms !== null) askStopPrograms(stopPrograms)
  // A question this page asked dux to raise opens its dialog, or shows as dux's
  // notice, even when the failure it ends was already told here, and takes
  // that notice away.
  let question: "opened" | "notice" | null = null
  if (event.tone === "error") {
    // Skip replayed refusals already prompted to the user.
    if (event.key && askedKeys.has(event.key)) return
    question = askReviewCopy(event)
    if (question === "opened") return
  }
  if (question === null && event.key && toldHere.has(event.key)) return
  if (question === null && suppressReleaseNotesStatus(event)) return
  // The final still reaches the toast; the dialog opens beside it.
  if (event.tone === "error") askReviewCopyForPrClone(event)
  forgetFinishedPrClone(event)
  showStatusToast(
    event.key,
    event.tone ?? "info",
    wireProse(event.message ?? "", event.segments),
    event.sticky ?? false,
    readCopyCommand(event.ask),
  )
}

function applyPushedWorkspace(event: EventsServerMessage): void {
  try {
    applyWorkspace(
      withClock(normalizeWorkspace(event.workspace as RawWorkspace), event.clock),
      loadWorkspaceSeq,
      true,
    )
    serverPushesWorkspace = true
  } catch (error) {
    console.warn("[dux] pushed workspace document rejected", error)
  }
}

function handleSessionChanges(event: EventsServerMessage): void {
  const id = event.id
  if (
    id === undefined ||
    id !== state.selectedSessionId ||
    !shouldWatchChanges(state, id)
  ) {
    return
  }
  const rev = event.rev
  // Refetch only on strictly newer revs to avoid megabyte JSON transfers;
  // revless events and error state always refetch.
  if (
    state.changes.phase === "error" ||
    rev === undefined ||
    rev > state.changes.rev
  ) {
    loadChanges(id)
  }
}

function handleSessionChangesTick(event: EventsServerMessage): void {
  const id = event.id
  if (
    id === undefined ||
    id !== state.selectedSessionId ||
    !shouldWatchChanges(state, id)
  ) {
    return
  }
  const session = state.spine?.sessions.find((s) => s.id === id)
  if (session !== undefined && isPlainFolderChanges(session.workspace)) {
    refreshAllExpandedFolders(id)
  }
}

type HeldStatus = {
  key: string | null | undefined
  tone: string
  message: Notice
  sticky: boolean
  copy: string | null
}

// The statuses the server replays as this page first connects, held until the
// replay ends so its successes can be told as one line; null outside it.
let openingReplay: {
  held: HeldStatus[]
  // Keys whose spinner the replay put on screen.
  busy: Set<string>
  ends: ReturnType<typeof setTimeout>
} | null = null
let heardConnected = false
// The replay is the frames right after `connected`; this bounds the wait for
// the first frame after it.
const OPENING_REPLAY_MS = 1500

function startOpeningReplay(): void {
  const first = !heardConnected
  heardConnected = true
  // A reconnect replays what this page has already shown, and a phone shows
  // fewer toasts at once and keeps its stack as it is.
  if (!first || isMobileViewport()) return
  openingReplay = { held: [], busy: new Set(), ends: setTimeout(endOpeningReplay, OPENING_REPLAY_MS) }
}

// A plain success; one that asks something or must stay is told as it is.
function foldable(status: HeldStatus): boolean {
  return (status.tone === "info" || status.tone === "success") && !status.sticky && status.copy === null
}

// The line about the successes goes first, so the warnings and errors stay in
// front of it.
function endOpeningReplay(): void {
  if (openingReplay === null) return
  const { held, busy, ends } = openingReplay
  openingReplay = null
  clearTimeout(ends)
  const successes = held.filter(foldable).length
  if (successes > 1) {
    notifySuccess(`${successes} operations finished successfully just before this page opened.`)
  }
  const folded = successes > 1 ? held.filter(foldable) : []
  // Statuses with no key share one id, and sonner drops a toast raised on an id
  // it was just told to dismiss; a toast raised on the id replaces the spinner.
  const raised = held.filter((status) => !folded.includes(status))
  const raisedIds = new Set(raised.map((status) => status.key ?? ANON_TOAST_ID))
  for (const status of folded) {
    // Its spinner ends with it rather than waiting out its guard.
    const id = status.key ?? ANON_TOAST_ID
    if (busy.has(id) && !raisedIds.has(id)) dismissNotification(id)
  }
  for (const status of raised) raiseStatusToast(status)
}

// Holds a final status the opening replay brings; a busy is told as it comes.
function holdOpeningStatus(status: HeldStatus): boolean {
  if (openingReplay === null) return false
  // A key is one operation, so a newer word on it replaces the older.
  openingReplay.held = openingReplay.held.filter((h) => status.key == null || h.key !== status.key)
  if (status.tone === "busy") {
    openingReplay.busy.add(status.key ?? ANON_TOAST_ID)
    return false
  }
  openingReplay.held.push(status)
  return true
}

function routeEvent(event: EventsServerMessage): void {
  if (event.event === "connected") {
    if (typeof event.id === "string") setConnectionId(event.id)
    startOpeningReplay()
    return
  }
  if (event.event !== "status") endOpeningReplay()
  switch (event.event) {
    case "status":
      handleStatusEvent(event)
      return
    case "status_cleared":
      dismissNotification(event.key ?? ANON_TOAST_ID)
      if (event.key) stopProgramsSettled(event.key)
      return
    case "config.changed":
      loadBootstrap()
      // Auth settings may have changed out-of-band (CLI, config edit, or another tab).
      void refreshAuthStatus()
      return
    case "workspace":
      applyPushedWorkspace(event)
      return
    case "projects.changed":
    case "sessions.changed":
      if (!serverPushesWorkspace) loadWorkspace()
      return
    case "pty.owner":
      if (typeof event.id === "string") {
        notifyPtyOwner(event.id, event.owner, event.epoch, event.device)
      }
      return
    case "session.changes":
      handleSessionChanges(event)
      return
    case "session.changes.tick":
      handleSessionChangesTick(event)
      return
  }
}

// Holds pushed frames and the recovery callback while a reopened socket's server identity is
// checked, keeping replaced opens' frames in order and applying only those from the confirmed run.
type HeldOpen = {
  owner: number
  frames: EventsServerMessage[]
  run: ServerIdentity | null
}
let held: HeldOpen[] | null = null
let heldRecovery: (() => void) | null = null
let openSeq = 0

eventsSocket.onEvent = (event) => {
  if (held !== null) {
    held[held.length - 1].frames.push(event)
    return
  }
  routeEvent(event)
}

function sameRun(a: ServerIdentity | null, b: ServerIdentity | null): boolean {
  return (
    a !== null &&
    b !== null &&
    a.instance !== null &&
    a.instance === b.instance &&
    a.process === b.process
  )
}

// Settles a held open on its identity answer: the newest open flushes same-run frames and
// recovery (or drops all); a replaced open records its run or removes itself.
function settleHeldOpen(
  owner: number | null,
  apply: boolean,
  current: ServerIdentity | null = null,
): void {
  if (held === null || owner === null) return
  const index = held.findIndex((open) => open.owner === owner)
  if (index === -1) return
  if (index !== held.length - 1) {
    if (apply && current !== null) held[index].run = current
    else held.splice(index, 1)
    return
  }
  const opens = held
  const recovery = heldRecovery
  held = null
  heldRecovery = null
  if (!apply) return
  const newest = opens[opens.length - 1]
  for (const open of opens.slice(0, -1)) {
    if (!sameRun(open.run, current)) continue
    for (const frame of open.frames) routeEvent(frame)
  }
  for (const frame of newest.frames) routeEvent(frame)
  recovery?.()
}

// Unknown identity keeps current behavior; a different instance or restarted run blocks apply.
function heldMayApply(current: ServerIdentity | null): boolean {
  if (current === null) return true
  if (noteReportedInstance(current.instance) === "different") return false
  return !serverChanged(serverIdentityBaseline, current)
}

function gateCovered(): boolean {
  const kind = getAuthPhase().kind
  return kind === "other_dux" || kind === "not_dux"
}

// Consumed by the first socket open so boot does not duplicate the initial load; reconnects always refetch.
let skipNextEventsOnOpenLoad = false

// Server run identity read at boot; null until known (unknown never forces a reload).
let serverIdentityBaseline: ServerIdentity | null = null

// Reprobe delays after an unknown identity read; repeats at the floor until a baseline is known,
// otherwise stops after the list until the next reconnect.
const IDENTITY_REPROBE_BACKOFF_MS = [5000, 10000, 20000, 40000, 60000, 60000]
const IDENTITY_REPROBE_FLOOR_MS = IDENTITY_REPROBE_BACKOFF_MS[IDENTITY_REPROBE_BACKOFF_MS.length - 1]
let identityReprobeTimer: ReturnType<typeof setTimeout> | null = null
let identityReprobesUsed = 0
let identityReprobesStopped = false

function cancelIdentityReprobe(): void {
  if (identityReprobeTimer === null) return
  clearTimeout(identityReprobeTimer)
  identityReprobeTimer = null
}

function resetIdentityReprobes(): void {
  cancelIdentityReprobe()
  identityReprobesUsed = 0
}

// Schedules one backoff reprobe (idempotent while a timer is already armed).
function scheduleIdentityReprobe(): void {
  if (!hasBrowser || identityReprobesStopped) return
  if (identityReprobeTimer !== null) return
  const gap =
    IDENTITY_REPROBE_BACKOFF_MS[identityReprobesUsed] ??
    (serverIdentityBaseline === null ? IDENTITY_REPROBE_FLOOR_MS : undefined)
  if (gap === undefined) return
  identityReprobesUsed += 1
  identityReprobeTimer = setTimeout(() => {
    identityReprobeTimer = null
    if (serverIdentityBaseline === null) void loadServerIdentityBaseline()
    else void reloadIfServerChanged()
  }, gap)
}

eventsSocket.onDispose = () => {
  identityReprobesStopped = true
  cancelIdentityReprobe()
}

// Captures the boot run identity for restart detection and opens the PTY retry gate on completion
// (even on failure, so an unreachable probe endpoint does not lock terminals).
async function loadServerIdentityBaseline(): Promise<void> {
  let answer: ServerIdentity | null
  try {
    answer = await fetchServerIdentity()
  } catch (e) {
    // Sign-in retries the check via `resumeAfterSignIn`.
    if (isAuthInterruption(e)) return
    throw e
  }
  if (answer !== null && noteBootInstance(answer.instance) === "different") {
    reportOtherDux()
    return
  }
  serverIdentityBaseline = answer
  noteServerValidated()
  if (serverIdentityBaseline === null) scheduleIdentityReprobe()
  else resetIdentityReprobes()
}

// Runs alongside reconnect recovery and triggers a hard reload if the server restarted.
let identityProbeSeq = 0

async function reloadIfServerChanged(owner: number | null = null): Promise<void> {
  const seq = ++identityProbeSeq
  const epoch = authEpoch()
  let current: ServerIdentity | null
  try {
    current = await fetchServerIdentity()
  } catch (e) {
    settleHeldOpen(owner, !gateCovered())
    if (isAuthInterruption(e)) return
    throw e
  }
  // A newer probe decides the page; this one only settles its own held open.
  if (seq !== identityProbeSeq) {
    settleHeldOpen(owner, !gateCovered() && heldMayApply(current), current)
    return
  }
  if (authEpoch() !== epoch || authPaused()) {
    settleHeldOpen(owner, !gateCovered())
    return
  }
  if (current !== null && noteReportedInstance(current.instance) === "different") {
    settleHeldOpen(owner, false)
    reportOtherDux()
    return
  }
  if (serverChanged(serverIdentityBaseline, current)) {
    // Publish before reloading so memories keyed to the old run stop being read while reload starts.
    noteServerRunProbe("changed")
    settleHeldOpen(owner, false)
    reloadLeavingNoModalEntry()
    return
  }
  settleHeldOpen(owner, true, current)
  noteServerRunProbe(current === null ? "unknown" : "same")
  // Reopen the PTY retry gate only once the run check resolves unchanged (not on earlier socket open).
  noteServerValidated()
  // Unknown opens the gate without latching sameness; reprobe so a transient failure cannot hide a restart.
  if (current === null) scheduleIdentityReprobe()
  else if (serverIdentityBaseline !== null) resetIdentityReprobes()
}

eventsSocket.onOpen = () => {
  const skippedBootLoad = skipNextEventsOnOpenLoad
  if (skipNextEventsOnOpenLoad) {
    skipNextEventsOnOpenLoad = false
  } else {
    // Capture the deep-linked route before `loadWorkspace` can eject it on a transient exit.
    armReconnectDeepLink()
    resetIdentityReprobes()
    if (serverIdentityBaseline === null) scheduleIdentityReprobe()
    const recover = () => {
      loadBootstrap()
      loadWorkspace()
      refreshChanges()
      if (worktreeCountsFailed) loadProjectWorktreeCounts()
      recheckStopPrograms()
    }
    if (openedInstance() !== null) {
      // Hold frames and recovery until the identity probe confirms this is the same dux instance.
      const owner = ++openSeq
      if (held === null) held = []
      held.push({ owner, frames: [], run: null })
      heldRecovery = recover
      void reloadIfServerChanged(owner).catch(() => settleHeldOpen(owner, !gateCovered()))
    } else {
      void reloadIfServerChanged()
      recover()
    }
    // Clear per-PTY epoch watermarks in case the server restarted at epoch 0.
    resetPtyOwnerEpochs()
  }
  // Revisions restart from 1 on a new server run, so drop the watermark on every socket open.
  resetAppliedWorkspaceRev()
  if (!skippedBootLoad) return
  refreshChanges()
}

// Recovers state after sign-in; refetches directly if the socket stayed open without an `onOpen`.
function resumeAfterSignIn(): void {
  skipNextEventsOnOpenLoad = false
  resetIdentityReprobes()
  if (serverIdentityBaseline === null) void loadServerIdentityBaseline()
  else void reloadIfServerChanged()
  if (state.conn !== "open") return
  armReconnectDeepLink()
  loadBootstrap()
  loadWorkspace()
  refreshChanges()
  if (worktreeCountsFailed) loadProjectWorktreeCounts()
  recheckStopPrograms()
}

function isDocumentVisible(): boolean {
  return (
    typeof document === "undefined" ||
    typeof document.visibilityState !== "string" ||
    document.visibilityState === "visible"
  )
}

function isChangesPaneOpen(s: DuxState): boolean {
  if (s.standaloneEditor) return false
  if (isMobileViewport()) return s.mobileScreen === "changes"
  return changesPaneShown(s, isNarrowComputerLayout())
}

function isChangesPaneDisplayed(s: DuxState): boolean {
  return isDocumentVisible() && isChangesPaneOpen(s)
}

function shouldKeepHiddenChanges(s: DuxState): boolean {
  return (
    !isDocumentVisible() &&
    isChangesPaneOpen(s) &&
    s.selectedSessionId !== null &&
    s.changes.sessionId === s.selectedSessionId
  )
}

function isPlainFolderOrPending(workspace: SessionView["workspace"]): boolean {
  if (isPlainFolderChanges(workspace)) return true
  return (
    workspace.kind === "folder" &&
    workspace.created_by_dux === true &&
    workspace.repo_status === "unprobed"
  )
}

// Git sessions stay subscribed while hidden so off-screen file counts stay live;
// plain folders are read only while a surface shows their agent's Changes pane.
function shouldWatchChanges(s: DuxState, sessionId: string | null): boolean {
  if (sessionId === null) return false
  if (isChangesPaneDisplayed(s)) return true
  const session = s.spine?.sessions.find((item) => item.id === sessionId)
  if (session === undefined) return false
  return !isPlainFolderOrPending(session.workspace)
}

let subscribedChangesSession: string | null = null
let syncingChangesSubscription = false

/** Aligns the `session:<id>:changes` subscription and fetch with selection and pane visibility. */
export function syncChangesSubscription(): void {
  if (syncingChangesSubscription) return
  const want = shouldWatchChanges(state, state.selectedSessionId)
    ? state.selectedSessionId
    : null
  if (want === subscribedChangesSession) {
    if (
      want === null &&
      state.changes.phase !== "idle" &&
      !shouldKeepHiddenChanges(state)
    ) {
      syncingChangesSubscription = true
      try {
        setState({ changes: emptyChanges() }, { syncChanges: false })
      } finally {
        syncingChangesSubscription = false
      }
    }
    return
  }
  const prev = subscribedChangesSession
  subscribedChangesSession = want
  syncingChangesSubscription = true
  try {
    if (prev !== null) eventsSocket.unsubscribe([changesTopic(prev)])
    if (want === null) {
      supersedeChangesFetch()
      // A hidden tab stops reading but keeps showing the selected agent's list,
      // so coming back does not flash an empty pane while the fresh read runs.
      if (!shouldKeepHiddenChanges(state) && state.changes.phase !== "idle") {
        setState({ changes: emptyChanges() }, { syncChanges: false })
      }
      return
    }
    if (state.changes.sessionId !== want || state.changes.phase === "idle") {
      setState({ changes: loadingChanges(want) }, { syncChanges: false })
    }
    // Subscribe before fetching so an invalidation racing the GET is not missed.
    eventsSocket.subscribe([changesTopic(want)])
    void restartChanges(want)
  } finally {
    syncingChangesSubscription = false
  }
}

// Single in-flight changed-files fetch per session: ordinary requests coalesce into one follow-up,
// while window-opening requests (`opensWindow`) abort and supersede the active generation.
interface ChangesFetchEntry {
  sessionId: string
  generation: number
  controller: AbortController
  settled: Promise<void>
  followUp: Promise<void> | null
}
let changesFetch: ChangesFetchEntry | null = null
let changesGeneration = 0
// Only the fetch that opened the current loading window may transition it to `error`.
let changesWindowOpener: ChangesFetchEntry | null = null
let changesRetryTimer: ReturnType<typeof setTimeout> | null = null
let changesUnavailableRetries = 0
const CHANGES_UNAVAILABLE_DEFAULT_SECS = 2
const MAX_CHANGES_UNAVAILABLE_RETRIES = 3

function clearChangesRetryTimer(): void {
  if (changesRetryTimer !== null) {
    clearTimeout(changesRetryTimer)
    changesRetryTimer = null
  }
}

function supersedeChangesFetch(keepRetries = false): void {
  changesGeneration += 1
  clearChangesRetryTimer()
  if (!keepRetries) changesUnavailableRetries = 0
  changesFetch?.controller.abort()
  changesFetch = null
  changesWindowOpener = null
}

function restartChanges(sessionId: string): Promise<void> {
  return loadChanges(sessionId, { opensWindow: true })
}

function loadChanges(
  sessionId: string,
  {
    opensWindow = false,
    keepRetries = false,
  }: { opensWindow?: boolean; keepRetries?: boolean } = {},
): Promise<void> {
  const current = changesFetch
  if (!opensWindow && current !== null && current.sessionId === sessionId) {
    current.followUp ??= current.settled.then(() =>
      state.selectedSessionId === sessionId &&
      current.generation === changesGeneration
        ? loadChanges(sessionId)
        : undefined,
    )
    return current.followUp
  }
  if (opensWindow) supersedeChangesFetch(keepRetries)
  else clearChangesRetryTimer()
  const entry: ChangesFetchEntry = {
    sessionId,
    generation: changesGeneration,
    controller: new AbortController(),
    settled: Promise.resolve(),
    followUp: null,
  }
  const live = () => entry.generation === changesGeneration
  entry.settled = fetchChanges(sessionId, entry.controller.signal)
    .then((resp) => {
      if (live()) applyChangesResponse(sessionId, resp)
    })
    .catch((err) => {
      if (live() && !(err instanceof ChangesFetchAborted)) {
        applyChangesError(sessionId, err, entry === changesWindowOpener)
      }
    })
    .finally(() => {
      if (changesFetch === entry) changesFetch = null
      if (changesWindowOpener === entry) changesWindowOpener = null
    })
  changesFetch = entry
  if (opensWindow) changesWindowOpener = entry
  return entry.settled
}

function applyChangesResponse(
  sessionId: string,
  resp: SessionChangesResponse,
): void {
  if (state.selectedSessionId !== sessionId) return
  if (state.changes.sessionId !== sessionId) return
  if (resp.rev < state.changes.rev) return
  clearChangesRetryTimer()
  changesUnavailableRetries = 0
  const previous = state.changes
  // Reuse unchanged file objects and skip setState when nothing changed to avoid global re-renders.
  const staged = reuseUnchangedFiles(previous.staged, resp.staged)
  const unstaged = reuseUnchangedFiles(previous.unstaged, resp.unstaged)
  if (
    previous.phase === "loaded" &&
    previous.rev === resp.rev &&
    previous.error === null &&
    staged === previous.staged &&
    unstaged === previous.unstaged
  ) {
    return
  }
  setState({
    changes: {
      sessionId,
      phase: "loaded",
      rev: resp.rev,
      staged,
      unstaged,
      error: null,
      errorKind: null,
    },
  })
}

function applyChangesError(
  sessionId: string,
  err: unknown,
  opensWindow: boolean,
): void {
  if (state.selectedSessionId !== sessionId) return
  if (state.changes.sessionId !== sessionId) return
  if (err instanceof ReplyError) {
    if (err.reason === "unknown" && err.subject === "session") {
      clearChangesRetryTimer()
      changesUnavailableRetries = 0
      setState({ changes: emptyChanges() })
      return
    }
    if (err.reason === "unavailable") {
      if (changesUnavailableRetries < MAX_CHANGES_UNAVAILABLE_RETRIES) {
        changesUnavailableRetries += 1
        const secs =
          err.retryAfter !== null && err.retryAfter > 0
            ? err.retryAfter
            : CHANGES_UNAVAILABLE_DEFAULT_SECS
        const gen = changesGeneration
        clearChangesRetryTimer()
        changesRetryTimer = setTimeout(() => {
          changesRetryTimer = null
          if (
            state.selectedSessionId === sessionId &&
            changesGeneration === gen &&
            shouldWatchChanges(state, sessionId)
          ) {
            void loadChanges(sessionId, {
              opensWindow: state.changes.phase === "loading",
              keepRetries: true,
            })
          }
        }, secs * 1000)
        return
      }
      if (state.changes.phase !== "loading") return
      setState({
        changes: {
          ...state.changes,
          sessionId,
          phase: "error",
          error: errorNotice(err, "Could not load changed files."),
          errorKind: "error",
        },
      })
      return
    }
    if (err.reason === "in-the-way" || err.reason === "refused" || err.reason === "invalid") {
      clearChangesRetryTimer()
      changesUnavailableRetries = 0
      const errorKind: ChangesErrorKind =
        err.reason === "invalid" ? "fault" : err.reason
      setState({
        changes: {
          ...state.changes,
          sessionId,
          phase: "error",
          error: errorNotice(err, "Could not load changed files."),
          errorKind,
        },
      })
      return
    }
  }
  if (!opensWindow || state.changes.phase !== "loading") return
  setState({
    changes: {
      ...state.changes,
      sessionId,
      phase: "error",
      error: errorNotice(err, "Could not load changed files."),
      errorKind: "error",
    },
  })
}

setChangesReadErrorHandler((sessionId, error) => {
  applyChangesError(sessionId, error, true)
})

/** Re-reads cached changes from the server; use `forceRefreshChanges` to re-query git. */
export function refreshChanges(): void {
  const id = state.selectedSessionId
  if (id === null || !shouldWatchChanges(state, id)) return
  setState({ changes: loadingChanges(id) })
  void restartChanges(id)
}

/** Quietly brings a session's changes up to date after a stale-list refusal or
 * partial batch without blanking the list; `force` re-queries git on the server first. */
export async function reconcileChanges(
  sessionId: string,
  { force = true }: { force?: boolean } = {},
): Promise<void> {
  if (state.selectedSessionId !== sessionId || !shouldWatchChanges(state, sessionId)) return
  if (force) {
    try {
      await git.refreshChanges(sessionId)
    } catch {
      // Fall through so the listing still catches up from the server cache if it can.
    }
  }
  if (state.selectedSessionId === sessionId && shouldWatchChanges(state, sessionId)) {
    await loadChanges(sessionId)
    refreshAllExpandedFolders(sessionId)
  }
}

/** Forces a server-side git refresh, then reloads changes even if the force POST fails. */
export async function forceRefreshChanges(): Promise<void> {
  const id = state.selectedSessionId
  if (id === null || !shouldWatchChanges(state, id)) return
  setState({ changes: loadingChanges(id) })
  supersedeChangesFetch()
  let handled = false
  try {
    await git.refreshChanges(id)
  } catch (err) {
    if (
      err instanceof ReplyError &&
      ((err.reason === "unknown" && err.subject === "session") ||
        err.reason === "in-the-way" ||
        err.reason === "refused" ||
        err.reason === "invalid")
    ) {
      handled = true
      applyChangesError(id, err, true)
      return
    }
    throw err
  } finally {
    if (!handled && state.selectedSessionId === id && shouldWatchChanges(state, id)) {
      await restartChanges(id)
      refreshAllExpandedFolders(id)
    }
  }
}

/** Pushes an agent's branch; dux's status tells how a push it took ends. */
export function pushAgentBranch(sessionId: string): Promise<void> {
  return git.push(sessionId).then(tellAccepted, (e: unknown) => {
    tellingFailedRecord(e)
    notifyError(errorNotice(e, "Could not push the agent's branch."))
  })
}

/** Pulls an agent's branch; dux's status tells how a pull it took ends. */
export function pullAgentBranch(sessionId: string): Promise<void> {
  return git.pull(sessionId).then(tellAccepted, (e: unknown) => {
    tellingFailedRecord(e)
    notifyError(errorNotice(e, "Could not pull the agent's branch."))
  })
}

// Coalesces the visibilitychange + focus pair browsers emit together on return.
let revisitRefreshInFlight: string | null = null

function refreshChangesOnRevisit(): void {
  if (!state.booted || state.offline || authPaused()) return
  const id = state.selectedSessionId
  if (
    id === null ||
    revisitRefreshInFlight === id ||
    !shouldWatchChanges(state, id)
  ) {
    return
  }
  const session = state.spine?.sessions.find((s) => s.id === id)
  if (session !== undefined && changesQuietReason(session.workspace) !== null) {
    return
  }
  revisitRefreshInFlight = id
  void git
    .refreshChanges(id)
    .then(() => {
      if (state.selectedSessionId === id && state.changes.phase === "error") {
        void loadChanges(id)
      }
    })
    .catch(() => {})
    .finally(() => {
      if (revisitRefreshInFlight === id) revisitRefreshInFlight = null
    })
}

// Monotonic sequence so out-of-order bootstrap fetches cannot overwrite a newer one.
let loadBootstrapSeq = 0

function loadBootstrap(): void {
  const seq = ++loadBootstrapSeq
  fetchBootstrap()
    .then((b) => {
      if (seq < loadBootstrapSeq) return
      applyBootstrap(b)
    })
    .catch((err) => {
      console.warn("[dux] bootstrap fetch failed; will retry on reconnect", err)
    })
}

/** Fetches the server's current bootstrap for conflict comparison, or null on failure. */
export function currentBootstrap(): Promise<Bootstrap | null> {
  return refetchBootstrap().catch(() => null)
}

function refetchBootstrap(): Promise<Bootstrap> {
  const seq = ++loadBootstrapSeq
  return fetchBootstrap().then((b) => {
    if (seq === loadBootstrapSeq) applyBootstrap(b)
    return b
  })
}

function reconcileConfirmedOverride<T>(
  override: T | null,
  configured: unknown,
): T | null {
  return override !== null && override === configured ? null : override
}

function applyBootstrap(b: Bootstrap): void {
  setStatusClearSeconds(b.status_clear_seconds)
  publishConnectionTiming(b)
  setState({
    bootstrap: b,
    changesPaneOverride: reconcileConfirmedOverride(
      state.changesPaneOverride,
      b.show_changes_pane,
    ),
    mobileAccessoryBarOverride: reconcileConfirmedOverride(
      state.mobileAccessoryBarOverride,
      b.mobile_accessory_bar ?? true,
    ),
    agentSort: reconcileConfirmedOverride(state.agentSort, b.agent_sort),
  })
  refreshAttentionChrome()
  offerAutomaticFirstLoad(b.pending_first_load ?? null)
  // Re-derive the clone destination if GitHub hosts changed in config.
  if (state.cloneProject) patchCloneProject({}, false)
}

function refreshAttentionChrome(): void {
  if (typeof document === "undefined") return
  refreshTabTitle()
  applyAttentionFavicon(
    state.bootstrap?.favicon,
    attentionCount() > 0 ? attentionCall(state.spine?.sessions ?? []) : null,
  )
}

// The setting wins immediately over a spine that has not yet dropped its flags.
function attentionCount(): number {
  return state.bootstrap?.attention_indicator === false
    ? 0
    : attentionCountForSurface(state.spine?.sessions ?? [], state.standaloneEditor)
}

// Cached separately because `document.title` reads back with collapsed whitespace.
let writtenTabTitle: string | null = null

function refreshTabTitle(): void {
  if (typeof document === "undefined") return
  const title = tabTitle(
    tabPosition({
      spine: state.spine,
      selectedTarget: state.selectedTarget,
      routeNotFound: state.routeNotFound,
      editorRoute: state.editorRoute,
      editorTabs: state.editorTabs,
      pendingSlotTab: state.pendingSlotTab,
      // A device that does not drive an agent is not told it has terminals.
      agentRowWatched: (sessionId) => rowWatchedFor(agentRowKey(sessionId)),
    }),
    resolveInstanceTitle(state.bootstrap?.title),
    attentionCount(),
  )
  if (title === writtenTabTitle) return
  writtenTabTitle = title
  document.title = title
}

// The take-over card coming or going changes the title with no state change.
subscribePaneCovers(refreshTabTitle)

// Orders concurrent workspace fetches; fetch-vs-push ordering uses server `rev`.
let loadWorkspaceSeq = 0

let workspaceApplies = 0

// Latched on the first applied workspace push; until then coarse change events trigger refetches.
let serverPushesWorkspace = false

// Highest workspace revision applied in the current server run; reset on every socket open.
let appliedWorkspaceRev: number | null = null

function resetAppliedWorkspaceRev(): void {
  appliedWorkspaceRev = null
}

function loadWorkspace(): void {
  const seq = ++loadWorkspaceSeq
  fetchWorkspace().then(
    (s) => {
      // Kept separate from fetch rejection so an apply error is not reported as a fetch failure.
      try {
        applyWorkspace(s, seq)
      } catch (err) {
        console.warn("[dux] spine apply failed", err)
      }
    },
    (err) => {
      console.warn("[dux] spine fetch failed; will retry on reconnect", err)
      if (
        seq === loadWorkspaceSeq &&
        state.spine === null &&
        err instanceof WorkspaceFetchError &&
        (isServerNoAnswer(err) || err.kind === "failed")
      ) {
        setState({
          workspaceError: errorNotice(err, "dux could not be reached."),
        })
      }
    },
  )
}

// Applies a workspace spine: sets state with reconciled overlays, restores/focuses, then prunes.
function applyWorkspace(rawSpine: Spine, seq: number, pushed = false): void {
  if (seq < loadWorkspaceSeq) return
  // Unrevisioned documents (older servers) always apply without advancing the watermark.
  const rev = rawSpine.rev
  if (rev !== undefined) {
    if (appliedWorkspaceRev !== null && rev <= appliedWorkspaceRev) return
  }
  noteServerClock(rawSpine.clock)
  const spine = rawSpine
  workspaceApplies += 1
  // Captured before swapping the spine so vanish navigation knows the prior row order.
  const previousSessions = state.spine?.sessions ?? []
  const previousTerminals = state.spine?.terminals ?? []
  const previousClosing = closingTerminalsOf(state.spine)
  const previousTerminalOrder = state.pendingTerminalOrder
  // Retire dormant-start latches once the spine reports either a live process or a failed run.
  const answeredTabIds = new Set(
    spine.sessions.flatMap((s) =>
      s.tabs.filter((t) => t.has_live_process || t.last_run_failed).map((t) => t.id),
    ),
  )
  const prunedDormant = state.startedDormantTabs.filter((id) => !answeredTabIds.has(id))
  noteTerminalRows(spine.terminals)
  for (const terminal of spine.terminals) createdTerminalsNotYetListed.delete(terminal.id)
  noteDepartedTabs(previousSessions, spine.sessions)
  for (const session of spine.sessions) {
    for (const tab of session.tabs) {
      addedAgentTabsNotYetListed.delete(tab.id)
    }
  }
  const pinMove = keepScreenThroughPinMove(spine)
  const bareOpenedSlot = selectedBareAddressOpensSlot()
  const firstWorkspace = state.spine === null
  const prevSelectedId = state.selectedSessionId
  const wasWatching =
    prevSelectedId !== null && shouldWatchChanges(state, prevSelectedId)
  setState({
    ...pinMove,
    spine,
    workspaceError: null,
    startedDormantTabs:
      prunedDormant.length === state.startedDormantTabs.length ? state.startedDormantTabs : prunedDormant,
    composeDrafts: pruneComposeDrafts(state.composeDrafts, spine),
    commitDrafts: pruneCommitDrafts(state.commitDrafts, spine),
    pendingAgentOrder: reconcilePendingAgentOrder(spine, state.pendingAgentOrder),
    pendingTerminalOrder: reconcilePendingTerminalOrder(spine, state.pendingTerminalOrder),
    pendingTerminalPlacement: reconcilePendingTerminalPlacement(
      spine,
      state.pendingTerminalPlacement,
    ),
    pendingRowTabOrder: reconcilePendingRowTabOrder(spine, state.pendingRowTabOrder, {
      seq,
      pushed,
      rev: rawSpine.rev,
    }),
    pendingTabOrder: reconcilePendingTabOrder(spine, state.pendingTabOrder, {
      seq,
      pushed,
      rev: rawSpine.rev,
    }),
    pendingSlotTab: reconcilePendingSlotTab(spine, state.pendingSlotTab),
  })
  restoreDeepLink(spine)
  retryRouteNotFound(spine)
  focusNewlyCreatedSession(spine)
  // Run editor vanish handling before prunes so dirty standalone tabs can hold open and explain why.
  if (!endOpenEditorIfRootGone(spine)) {
    if (firstWorkspace) settleSelectionBeforeWorkspace(spine)
    pruneSelectionIfGone(
      spine,
      previousSessions,
      previousTerminals,
      previousClosing,
      previousTerminalOrder,
    )
    pruneEditorStateIfGone(spine)
  }
  forgetSettledCloses(spine)
  restoreReconnectDeepLink(spine)
  // Respells the URL if a pin move or remembered tab changed whether the bare address opens the slot.
  if (pinMove !== null || selectedBareAddressOpensSlot() !== bareOpenedSlot) syncUrl("replace")
  refreshAttentionChrome()
  // When the selected agent's changes mode flips (e.g. startup probe settling or `git init`),
  // fetch the listing for the new mode without waiting for the next poll tick.
  const selectedId = state.selectedSessionId
  if (selectedId !== null) {
    const before = previousSessions.find((s) => s.id === selectedId)
    const after = spine.sessions.find((s) => s.id === selectedId)
    if (
      before !== undefined &&
      after !== undefined &&
      changesSurfaceMode(before) !== changesSurfaceMode(after) &&
      changesQuietReason(after.workspace) === null &&
      shouldWatchChanges(state, selectedId) &&
      (selectedId !== prevSelectedId || wasWatching)
    ) {
      void restartChanges(selectedId)
    }
  }
  // Recorded at the end so a throw during reconciliation does not mark this revision applied.
  if (rev !== undefined) appliedWorkspaceRev = rev
}

function changesSurfaceMode(session: SessionView): "quiet" | "plain" | "git" {
  if (changesQuietReason(session.workspace) !== null) return "quiet"
  return isPlainFolderChanges(session.workspace) ? "plain" : "git"
}

// Preserves the visible tab/card when the selected agent's slot pin moves to another surviving tab.
function keepScreenThroughPinMove(spine: Spine): Partial<DuxState> | null {
  const sessionId = state.selectedSessionId
  if (sessionId === null) return null
  const before = state.spine?.sessions.find((s) => s.id === sessionId)
  const after = spine.sessions.find((s) => s.id === sessionId)
  if (before === undefined || after === undefined) return null
  const was = slotTabIdOf(sessionId, before, state.pendingSlotTab)
  const now = after.slot_tab_id
  if (was === undefined || was === now || !after.tabs.some((t) => t.id === was)) return null
  const patch: Partial<DuxState> = {}
  const remembered = state.stackTabs[sessionId] ?? readStackMemory(sessionId).tab
  const shownTabRemembered =
    remembered !== null && remembered !== undefined && after.tabs.some((t) => t.id === remembered)
  const target = state.selectedTarget
  const shown =
    target?.kind === "agent"
      ? isSlotTabTarget(sessionId, target.tabId)
        ? was
        : target.tabId
      : shownTabRemembered
        ? remembered
        : was
  const taking = after.tabs.find((t) => t.id === now)
  if (
    shown === now &&
    taking !== undefined &&
    !taking.has_live_process &&
    !state.startedDormantTabs.includes(now)
  ) {
    patch.endedInViewTab = now
  }
  if (target?.kind === "terminal" && !shownTabRemembered) {
    patch.stackTabs = { ...state.stackTabs, [sessionId]: was }
  }
  return patch
}

function pruneEditorStateIfGone(spine: Spine): void {
  const live = liveEditorRootKeys(spine)
  pruneDeadEditorTabs(live, null)
  const openRoot = state.editorTarget?.root ?? state.editorRoute?.root ?? null
  if (openRoot !== null && !live.has(rootKey(openRoot))) {
    // State-only clear: `pruneSelectionIfGone` already rewrote the URL without the editor suffix.
    clearEditorStateSilently()
  }
}

// Every root key this spine can still answer for. The terminal owner here is
// fabricated: only the STANDALONE variant is written, whatever the terminal's
// real owner is, and that is correct only because `rootKey` keys a terminal
// root by its id alone and ignores the owner.
function liveEditorRootKeys(spine: Spine): Set<string> {
  return new Set([
    ...spine.sessions.map((session) => rootKey(agentRoot(session.id))),
    ...spine.terminals.map((terminal) =>
      rootKey({
        kind: "terminal",
        terminalId: terminal.id,
        owner: { kind: "standalone" },
      }),
    ),
  ])
}

// Drops tabs and drafts for gone roots except `heldKey`, which protects a dirty vanish-hold.
function pruneDeadEditorTabs(live: Set<string>, heldKey: string | null): void {
  for (const key of Object.keys(state.editorTabs)) {
    if (key === heldKey) continue
    if (!live.has(key)) clearEditorTabsForKey(key)
  }
}

function reconcilePendingAgentOrder(
  spine: Spine,
  pending: string[] | null,
): string[] | null {
  if (!pending) return null
  const serverIds = spine.sessions.map((s) => s.id)
  return overlayShown(serverIds, pending) ? null : pending
}

// Clears once the spine's sorted terminal ids show the dragged order (with row tabs grouped).
function reconcilePendingTerminalOrder(
  spine: Spine,
  pending: string[] | null,
): string[] | null {
  if (!pending) return null
  const serverIds = spine.terminals
    .slice()
    .sort((a, b) => a.sort_order - b.sort_order)
    .map((t) => t.id)
  return overlayShown(serverIds, rowTabsTogether(pending, spine.terminals)) ? null : pending
}

// Gathers each terminal row's tabs at the position of its first appearance in `order`.
function rowTabsTogether(order: readonly string[], terminals: readonly TerminalView[]): string[] {
  const rowOf = new Map(terminals.map((t) => [t.id, t.row?.id]))
  const placed = new Set<string>()
  const out: string[] = []
  for (const id of order) {
    const rowId = rowOf.get(id)
    if (rowId === undefined) {
      out.push(id)
    } else if (!placed.has(rowId)) {
      placed.add(rowId)
      out.push(...terminalRowTabs(terminals, rowId).map((t) => t.id))
    }
  }
  return out
}

function reconcilePendingTerminalPlacement(
  spine: Spine,
  pending: Record<string, string | null>,
): Record<string, string | null> {
  const entries = Object.entries(pending)
  if (entries.length === 0) return pending
  const kept = entries.filter(([terminalId, after]) => {
    const terminal = spine.terminals.find((t) => t.id === terminalId)
    return terminal !== undefined && (terminal.list_after ?? null) !== after
  })
  return kept.length === entries.length ? pending : Object.fromEntries(kept)
}

function reconcilePendingRowTabOrder(
  spine: Spine,
  pending: Record<string, PendingRowTabOrder>,
  doc: { seq: number; pushed: boolean; rev: number | undefined },
): Record<string, PendingRowTabOrder> {
  const entries = Object.entries(pending)
  if (entries.length === 0) return pending
  const kept = entries.filter(([rowId, entry]) => {
    const ids = terminalRowTabs(spine.terminals, rowId).map((t) => t.id)
    if (ids.length === 0 || overlayShown(ids, entry.ids)) return false
    return entry.answered === null || !madeAfterAnswer(entry.answered, doc)
  })
  return kept.length === entries.length ? pending : Object.fromEntries(kept)
}

// Checks whether a workspace document post-dates a reorder reply (by `rev` for pushes, `seq` for fetches).
function madeAfterAnswer(
  answered: { seq: number; minRev: number | null },
  doc: { seq: number; pushed: boolean; rev: number | undefined },
): boolean {
  return doc.pushed
    ? doc.rev !== undefined && answered.minRev !== null && doc.rev >= answered.minRev
    : doc.seq > answered.seq
}

function reconcilePendingTabOrder(
  spine: Spine,
  pending: Record<string, PendingTabOrder>,
  doc: { seq: number; pushed: boolean; rev: number | undefined },
): Record<string, PendingTabOrder> {
  const entries = Object.entries(pending).filter(([sessionId, entry]) => {
    const session = spine.sessions.find((s) => s.id === sessionId)
    if (session === undefined) return false
    if (
      overlayShown(
        session.tabs.map((t) => t.id),
        entry.ids,
      )
    ) {
      return false
    }
    return entry.answered === null || !madeAfterAnswer(entry.answered, doc)
  })
  if (entries.length === Object.keys(pending).length) return pending
  return Object.fromEntries(entries)
}

// Retires a slot promotion once the closed tab disappears (not by checking `slot_tab_id`,
// which another client may promote again first).
function reconcilePendingSlotTab(
  spine: Spine,
  pending: Record<string, PendingSlotTab>,
): Record<string, PendingSlotTab> {
  const entries = Object.entries(pending).filter(([sessionId, promotion]) => {
    const session = spine.sessions.find((s) => s.id === sessionId)
    return (
      session !== undefined &&
      session.tabs.some((t) => t.id === promotion.closedTabId)
    )
  })
  if (entries.length === Object.keys(pending).length) return pending
  return Object.fromEntries(entries)
}

function slotTabIdFor(sessionId: string): string {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  return (
    slotTabIdOf(sessionId, session, state.pendingSlotTab) ??
    slotTabTargetId(sessionId)
  )
}

// Matches either the resolved slot tab id or the pre-spine session-id placeholder.
function isSlotTabOf(sessionId: string, tabId: string): boolean {
  return tabId === slotTabIdFor(sessionId) || isSlotTabTarget(sessionId, tabId)
}

// Checks a selection made before any workspace arrived against the first one, which it never had a
// row to vanish from. An agent, or a terminal's owning agent, the workspace lacks shows the agent
// as not found; a terminal missing from an agent or owner that exists shows the terminal as not
// found. A terminal the person just created is kept until a workspace lists it.
function settleSelectionBeforeWorkspace(spine: Spine): void {
  const target = state.selectedTarget
  if (!target) return
  const sessionId = targetSessionId(target)
  if (sessionId !== null && !spine.sessions.some((s) => s.id === sessionId)) {
    setRouteNotFound(sessionId)
    return
  }
  if (target.kind === "agent") return
  if (ownerShowsTerminal(spine, target.owner, target.terminalId)) return
  if (createdTerminalsNotYetListed.has(target.terminalId)) return
  setTerminalNotFound(target.terminalId, target.owner)
}

// Redirects the selection when the focused agent, tab, or terminal disappears from the spine.
function pruneSelectionIfGone(
  spine: Spine,
  previous: SessionView[],
  previousTerminals: readonly TerminalView[],
  previousClosing: readonly ClosingTerminalView[],
  previousTerminalOrder: string[] | null,
): void {
  const target = state.selectedTarget
  if (!target) return
  if (target.kind === "agent") {
    const session = spine.sessions.find((s) => s.id === target.sessionId)
    const tabMissing =
      session !== undefined &&
      !isFirstTab(session, target.tabId) &&
      !session.tabs.some((t) => t.id === target.tabId)
    if (tabMissing && addedAgentTabsNotYetListed.has(target.tabId)) {
      checkAddedAgentTabStillThere(target.sessionId, target.tabId)
      return
    }
    if (!session) {
      navigateAfterVanish(spine, previous, target.sessionId)
    } else if (tabMissing) {
      // A tab closed from elsewhere stays on screen as its closing card until
      // its program exits; one this page closed has already moved the view on.
      if (closingTabOf(session, target.tabId) !== undefined && !closedHereIds.has(target.tabId)) return
      // Replace so Back never lands on the closed tab; preserve mobile Changes screen.
      const before = previous.find((s) => s.id === target.sessionId)
      const neighbour =
        before !== undefined && closingTabOf(before, target.tabId) !== undefined
          ? drawnTabNeighbour(before, session, target.tabId)
          : tabAfterClose(before?.tabs ?? [], target.tabId)
      if (neighbour !== undefined && session.tabs.some((t) => t.id === neighbour)) {
        selectTab(target.sessionId, neighbour, {
          urlMode: "replace",
          changes: state.mobileScreen === "changes",
        })
      } else {
        selectSessionRoute(
          target.sessionId,
          "replace",
          state.mobileScreen === "changes",
        )
      }
    } else {
      followDockAfterClose(spine, previousTerminals, previousTerminalOrder, target.sessionId)
    }
    return
  }
  const owner = target.owner
  const stillExists = ownerHasTerminal(spine.terminals, owner, target.terminalId)
  if (!stillExists && createdTerminalsNotYetListed.has(target.terminalId)) {
    checkCreatedTerminalStillRuns(target.terminalId)
    return
  }
  // A terminal closed from elsewhere stays on screen as its closing card in its
  // pane until its shell exits; one this page closed moves the view on.
  if (
    !stillExists &&
    closingTerminalOf(spine, target.terminalId) !== undefined &&
    !closedHereIds.has(target.terminalId)
  ) {
    return
  }
  // A closing one that left is not in the previous open terminals; its
  // neighbour is read off its strip as it was drawn.
  const wasClosing = previousClosing.find((c) => c.id === target.terminalId)
  const dockSession = owner.kind === "session" ? owner.sessionId : null
  if (stillExists && dockSession !== null) {
    followStackTabAfterClose(spine, previous, dockSession)
    return
  }
  if (!stillExists && dockSession !== null && spine.sessions.some((s) => s.id === dockSession)) {
    const neighbour =
      wasClosing !== undefined
        ? drawnTerminalNeighbour(previousTerminals, previousClosing, spine.terminals, wasClosing)
        : dockNeighbour(
            previousTerminals,
            previousTerminalOrder,
            spine.terminals,
            dockSession,
            target.terminalId,
          )
    if (neighbour !== null) {
      fallBackTo(() => selectTerminal(neighbour, owner, { urlMode: "replace" }))
      return
    }
    fallBackTo(() => showAgentAfterDock(spine, dockSession))
    return
  }
  const rowNeighbour = stillExists
    ? null
    : wasClosing !== undefined
      ? drawnTerminalNeighbour(previousTerminals, previousClosing, spine.terminals, wasClosing)
      : terminalRowNeighbour(previousTerminals, spine.terminals, target.terminalId)
  if (rowNeighbour !== null) {
    fallBackTo(() => selectTerminal(rowNeighbour, owner, { urlMode: "replace" }))
    return
  }
  if (!stillExists) {
    const ownerSession = ownerSessionId(owner)
    const fallback =
      ownerSession !== null && spine.sessions.some((s) => s.id === ownerSession)
        ? ownerSession
        : null
    fallBackTo(() => selectSessionRoute(fallback, "replace"))
  }
}

/** The terminal of `now` nearest to `closed`, a closing one, in its dock or row
 * as `before` and `beforeClosing` drew it, its right first; null when none is open. */
function drawnTerminalNeighbour(
  before: readonly TerminalView[],
  beforeClosing: readonly ClosingTerminalView[],
  now: readonly TerminalView[],
  closed: ClosingTerminalView,
): string | null {
  const rowId = closed.row?.id
  const sessionId = ownerSessionId(ownerRefFromWire(closed.owner))
  let order: string[]
  if (rowId !== undefined) {
    order = drawnRowTabs(
      terminalRowTabs(before, rowId, state.pendingRowTabOrder),
      rowClosingTerminals(beforeClosing, rowId),
    ).map((d) => d.item.id)
  } else if (sessionId !== null) {
    const own = terminalsForOwner(before, { kind: "session", sessionId }).sort(
      (a, b) => a.sort_order - b.sort_order,
    )
    order = drawnDock(own, dockClosingTerminals(beforeClosing, sessionId)).map((d) => d.item.id)
  } else {
    return null
  }
  const alive = new Set(now.map((t) => t.id))
  const at = order.indexOf(closed.id)
  if (at === -1) return null
  return [...order.slice(at + 1), ...order.slice(0, at).reverse()].find((id) => alive.has(id)) ?? null
}

/** The open tab of `now` nearest to closing tab `tabId` in `before`'s strip as
 * drawn, its right first; undefined when none is open. */
function drawnTabNeighbour(
  before: SessionView,
  now: SessionView,
  tabId: string,
): string | undefined {
  const order = drawnAgentTabs(before.tabs, closingTabsOf(before)).map((d) => d.item.id)
  const at = order.indexOf(tabId)
  if (at === -1) return undefined
  const open = new Set(now.tabs.map((t) => t.id))
  return [...order.slice(at + 1), ...order.slice(0, at).reverse()].find((id) => open.has(id))
}

function followStackTabAfterClose(spine: Spine, previous: SessionView[], sessionId: string): void {
  const onTop = state.stackTabs[sessionId] ?? readStackMemory(sessionId).tab
  const session = spine.sessions.find((s) => s.id === sessionId)
  if (onTop === null || onTop === undefined || session === undefined) return
  if (session.tabs.some((t) => t.id === onTop)) return
  const neighbour = tabAfterClose(previous.find((s) => s.id === sessionId)?.tabs ?? [], onTop)
  const landing =
    neighbour !== undefined && session.tabs.some((t) => t.id === neighbour)
      ? neighbour
      : session.slot_tab_id
  writeStackMemory(sessionId, { tab: landing })
  setState({ stackTabs: { ...state.stackTabs, [sessionId]: landing } })
  syncUrl("replace")
}

function followDockAfterClose(
  spine: Spine,
  previousTerminals: readonly TerminalView[],
  previousTerminalOrder: string[] | null,
  sessionId: string,
): void {
  const front = state.stackTerminals[sessionId] ?? readStackMemory(sessionId).terminal
  if (front === null || front === undefined) return
  if (ownerHasTerminal(spine.terminals, { kind: "session", sessionId }, front)) return
  const neighbour = dockNeighbour(
    previousTerminals,
    previousTerminalOrder,
    spine.terminals,
    sessionId,
    front,
  )
  if (neighbour === null) return
  writeStackMemory(sessionId, { terminal: neighbour })
  setState({ stackTerminals: { ...state.stackTerminals, [sessionId]: neighbour } })
}

function navigateAfterVanish(
  spine: Spine,
  previous: SessionView[],
  goneSessionId: string,
): void {
  // Mobile returns to the hub (a neighbouring row would fill the screen identically).
  if (isMobileViewport()) {
    fallBackTo(() => selectSessionRoute(null, "replace"))
    return
  }
  // Apply pending drag order first so the neighbour matches what was on screen.
  const pending = state.pendingAgentOrder
  const next = nextActiveSessionId(
    pending ? reorderById(previous, pending) : previous,
    pending ? reorderById(spine.sessions, pending) : spine.sessions,
    goneSessionId,
    agentSortValue(state),
    spine.terminals,
  )
  fallBackTo(() => selectSessionRoute(next, "replace"))
}

// Exceeds the server's 60s `FROM_PR_CREATE_AWAIT_TIMEOUT` while expiring abandoned creates.
const CREATE_FOCUS_TTL_MS = 90_000

// Clone tokens do not expire until the operation record finishes.
function createFocusExpired(
  pending: NonNullable<DuxState["pendingCreateFocus"]>,
  now: number,
): boolean {
  const age = now - pending.armedAt
  const scope = pending.scope
  switch (scope.kind) {
    case "project":
    case "standalone":
      return age > CREATE_FOCUS_TTL_MS
    case "clone":
      return scope.finished && age > CREATE_FOCUS_TTL_MS
    default:
      return assertNever(scope)
  }
}

// Snapshots existing session ids right before create so only this client focuses the new agent.
function armCreateFocus(scope: CreateFocusScope): void {
  const knownIds = (state.spine?.sessions ?? []).map((s) => s.id)
  setState({
    pendingCreateFocus: { knownIds, scope, armedAt: Date.now() },
    projectsDialogOpen: false,
  })
}

function sessionInCreateScope(
  session: SessionView,
  scope: CreateFocusScope,
): boolean {
  const projectId = workspaceProjectId(session.workspace)
  switch (scope.kind) {
    case "project":
      return projectId === scope.projectId
    // Server canonicalizes standalone paths, so project absence is the only stable match.
    case "standalone":
      return projectId === null
    case "clone":
      return scope.created.includes(session.id)
    default:
      return assertNever(scope)
  }
}

function focusNewlyCreatedSession(spine: Spine): void {
  const pending = state.pendingCreateFocus
  if (!pending) return
  if (createFocusExpired(pending, Date.now())) {
    setState({ pendingCreateFocus: null })
    return
  }
  const known = new Set(pending.knownIds)
  const scope = pending.scope
  const created = spine.sessions.find(
    (s) => (scope.kind === "clone" || !known.has(s.id)) && sessionInCreateScope(s, scope),
  )
  if (!created) {
    if (scope.kind === "clone") askCloneRecordAboutNewAgents(spine, pending.knownIds, scope)
    return
  }
  setState({ pendingCreateFocus: null })
  // Expand the owning project so the focused row is visible if it was collapsed.
  const createdProjectId = workspaceProjectId(created.workspace)
  if (createdProjectId) setProjectOpen(createdProjectId, true)
  selectSession(created.id)
}

// Long-poll wait matching the server cap, plus a retry pause when it returns early.
const CLONE_RECORD_WAIT_SECONDS = 25
const CLONE_RECORD_PAUSE_MS = 2_000

type CloneScope = Extract<CreateFocusScope, { kind: "clone" }>

function cloneFocusFor(request: number): CloneScope | null {
  const scope = state.pendingCreateFocus?.scope
  return scope?.kind === "clone" && scope.request === request ? scope : null
}

function applyCloneRecord(request: number, view: OperationView): void {
  const pending = state.pendingCreateFocus
  const scope = cloneFocusFor(request)
  if (!pending || !scope || scope.finished) return
  const finished = view.state === "succeeded" || view.state === "failed" || view.state === "partial"
  const created = Array.isArray(view.created) ? view.created : []
  setState({
    pendingCreateFocus: {
      ...pending,
      scope: { ...scope, created, finished },
      armedAt: finished ? Date.now() : pending.armedAt,
    },
  })
  if (state.spine) focusNewlyCreatedSession(state.spine)
  if (finished && view.state !== "succeeded" && cloneFocusFor(request)) {
    setState({ pendingCreateFocus: null })
  }
}

const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

// Polls the clone operation until it finishes or reports unknown operation; retries transient errors.
async function followCloneRecord(request: number, opId: string): Promise<void> {
  while (cloneFocusFor(request) && !cloneFocusFor(request)?.finished) {
    try {
      const view = await projectsApi.operation(opId, CLONE_RECORD_WAIT_SECONDS)
      applyCloneRecord(request, view)
    } catch (e) {
      if (e instanceof ProjectsApiError && e.reason === "unknown" && e.subject === "operation") {
        if (cloneFocusFor(request)) setState({ pendingCreateFocus: null })
        return
      }
    }
    if (cloneFocusFor(request)?.finished !== false) return
    await pause(CLONE_RECORD_PAUSE_MS)
  }
}

// Probes immediately when an unknown session appears, since the long poll waits for the final outcome.
function askCloneRecordAboutNewAgents(
  spine: Spine,
  knownIds: string[],
  scope: CloneScope,
): void {
  if (scope.opId === null || scope.finished) return
  const known = new Set(knownIds)
  if (spine.sessions.every((s) => known.has(s.id))) return
  const pending = state.pendingCreateFocus
  if (!pending) return
  setState({
    pendingCreateFocus: { ...pending, knownIds: spine.sessions.map((s) => s.id) },
  })
  const { request, opId } = scope
  projectsApi
    .operation(opId, 0)
    .then((view) => applyCloneRecord(request, view))
    .catch((e) => {
      if (e instanceof ProjectsApiError && e.reason === "unknown" && e.subject === "operation") {
        if (cloneFocusFor(request)) setState({ pendingCreateFocus: null })
      }
    })
}

/** Records an explicit expand/collapse choice for a project; absent entries default to open when non-empty. */
export function setProjectOpen(projectId: string, open: boolean): void {
  if (state.projectOpen[projectId] === open) return
  setState({ projectOpen: { ...state.projectOpen, [projectId]: open } })
}

eventsSocket.onPlan = (plan) => {
  setState({ reconnectPlan: plan })
  // Hold terminal retries shut only while the app socket has stopped trying.
  setAppSocketGivenUp(plan.phase === "given_up")
}

eventsSocket.onConn = (conn) => {
  // Connection drops invalidate optimistic reorders and pre-drop create-focus snapshots.
  const patch =
    conn === "closed" || conn === "failed" ? clearPendingClientIntent() : {}
  // Keep `offline` latched through intermediate `connecting` retries so OfflineOverlay does not flicker.
  const offline =
    conn === "open"
      ? false
      : conn === "closed" || conn === "failed"
        ? true
        : state.offline
  setState({ conn, offline, ...patch })
  // Drop the dead socket's id so REST actions during reconnect fall back to broadcast scope.
  if (conn === "closed" || conn === "failed") setConnectionId(null)
  // Re-gate PTY attaches until the next open's identity check confirms the server run.
  if (conn === "closed" || conn === "failed") clearServerValidated()
  // Ask the status route whether the session ended, since a refused upgrade looks like a normal drop.
  if (conn === "closed" || conn === "failed") void probeAfterDrop()
}

function clearPendingOrders(): Partial<DuxState> {
  return {
    pendingAgentOrder: null,
    pendingTerminalOrder: null,
    pendingTerminalPlacement: {},
    pendingRowTabOrder: {},
    pendingTabOrder: {},
  }
}

// Clears transient client intent on disconnect/error; kept apart from `clearPendingOrders`
// so failed reorders do not cancel an in-flight create-focus.
function clearPendingClientIntent(): Partial<DuxState> {
  return {
    ...clearPendingOrders(),
    // Clone tokens match by operation record id, so they remain valid across disconnects.
    pendingCreateFocus:
      state.pendingCreateFocus?.scope.kind === "clone" ? state.pendingCreateFocus : null,
    changesPaneOverride: null,
    mobileAccessoryBarOverride: null,
  }
}

// Stable sonner id for unkeyed status updates so updates replace in place and clears dismiss it.
const ANON_TOAST_ID = "dux-anon-status"

function showStatusToast(
  key: string | null | undefined,
  tone: string,
  message: Notice,
  sticky: boolean,
  copy: string | null = null,
): void {
  const status = { key, tone, message, sticky, copy }
  if (!holdOpeningStatus(status)) raiseStatusToast(status)
}

function raiseStatusToast({ key, tone, message, sticky, copy }: HeldStatus): void {
  const id = key ?? ANON_TOAST_ID
  const action = copy === null ? undefined : copyCommandAction(copy, id)
  notifyStatus(tone, message, { id, sticky, action })
}

function boot(): void {
  setState({ booted: true })
  // Skip the initial socket open's refetch since boot starts those loads here.
  skipNextEventsOnOpenLoad = true
  eventsSocket.connect()
  loadBootstrap()
  loadWorkspace()
  void loadServerIdentityBaseline()
}
// Gate PTY attaches while signed out until a post-sign-in identity check runs.
subscribeAuth(() => {
  if (authPaused()) clearServerValidated()
  if (getAuthPhase().kind === "other_dux") eventsSocket.close()
})

if (hasBrowser) {
  onAuthOpen(() => {
    if (state.booted) resumeAfterSignIn()
    else boot()
  })
  void initAuthGate()
}

if (hasBrowser) {
  window.addEventListener("popstate", () => {
    onTraversal()
  })
  // Listen to both events: jsdom fires only `hashchange` on fragment writes while browsers fire both.
  window.addEventListener("hashchange", () => {
    onTraversal()
  })
  onModalsChange(scheduleModalReconcile)
  // A load onto a modal entry (a reload while one was open) steps off it. After
  // this module has finished loading, since the history state it uses is
  // declared further down.
  queueMicrotask(() => {
    recoverFromStrandedModalEntry()
    rememberEntryIndex()
  })
}

export function useDux(): DuxState {
  // Server snapshot matches client because state lives at module scope, not in the DOM.
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}

/** Subscribes to a slice of state; `select` must return a stable reference already held in state
 *  (never a freshly allocated object or array) or `useSyncExternalStore` will loop. */
export function useDuxSelector<T>(select: (state: DuxState) => T): T {
  const read = () => select(state)
  return useSyncExternalStore(subscribe, read, read)
}

// --- Routing ---

// Parse a deep-link hash into a target, or null when it is absent/malformed.
// The three shapes are mutually exclusive, so the first one that MATCHES
// answers, malformed contents included.
//
// The patterns are function-local rather than module constants: this runs at
// module init, where a constant declared further down the file is still in the
// temporal dead zone.
function parseSelectionHash(hash: string): SelectedTarget | null {
  return parseAddress(hash)?.target ?? null
}

/** Provider tab on top of an agent's stack and optional front dock terminal. */
export interface AgentAddress {
  tabId: string
  terminalId: string | null
}

function parseAddress(
  hash: string,
): { target: SelectedTarget; stack?: AgentAddress } | null {
  const project = hash.match(/^#\/project\/([^/]+)\/terminal\/([^/]+)$/)
  if (project) return withoutStack(projectTerminalTarget(project))
  const standalone = hash.match(/^#\/terminal\/([^/]+)$/)
  if (standalone) return withoutStack(standaloneTerminalTarget(standalone))
  const agent = hash.match(/^#\/agent\/([^/]+)(?:\/tab\/([^/]+))?(?:\/terminal\/([^/]+))?$/)
  return agent ? agentAddress(agent) : null
}

function withoutStack(target: SelectedTarget | null): { target: SelectedTarget } | null {
  return target === null ? null : { target }
}

function decodeSegment(raw: string): string | null {
  try {
    return decodeURIComponent(raw) || null
  } catch {
    return null
  }
}

function projectTerminalTarget(m: RegExpMatchArray): SelectedTarget | null {
  const projectId = decodeSegment(m[1])
  const terminalId = decodeSegment(m[2])
  if (!projectId || !terminalId) return null
  return { kind: "terminal", terminalId, owner: { kind: "project", projectId } }
}

function standaloneTerminalTarget(m: RegExpMatchArray): SelectedTarget | null {
  const terminalId = decodeSegment(m[1])
  if (!terminalId) return null
  return { kind: "terminal", terminalId, owner: { kind: "standalone" } }
}

function agentAddress(
  m: RegExpMatchArray,
): { target: SelectedTarget; stack?: AgentAddress } | null {
  const sessionId = decodeSegment(m[1])
  if (!sessionId) return null
  const tabId = m[2] === undefined ? slotTabTargetId(sessionId) : decodeSegment(m[2])
  if (!tabId) return null
  const terminalId = m[3] === undefined ? null : decodeSegment(m[3])
  if (terminalId === "") return null
  if (m[3] !== undefined && terminalId === null) return null
  if (terminalId !== null) {
    return {
      target: { kind: "terminal", terminalId, owner: { kind: "session", sessionId } },
      ...(m[2] === undefined ? {} : { stack: { tabId, terminalId } }),
    }
  }
  return { target: { kind: "agent", sessionId, tabId } }
}

function selectionHash(target: SelectedTarget | null): string {
  if (!target) return ""
  if (target.kind === "terminal") {
    const owner = target.owner
    const tid = encodeURIComponent(target.terminalId)
    switch (owner.kind) {
      case "project":
        return `#/project/${encodeURIComponent(owner.projectId)}/terminal/${tid}`
      case "session":
        return `#/agent/${encodeURIComponent(owner.sessionId)}/terminal/${tid}`
      case "standalone":
        return `#/terminal/${tid}`
      default:
        return assertNever(owner)
    }
  }
  return agentAddressHash(target.sessionId, { tabId: target.tabId, terminalId: null })
}

function selectedBareAddressOpensSlot(): boolean | null {
  const session = state.spine?.sessions.find((s) => s.id === state.selectedSessionId)
  return session ? isFirstTab(session, resolveFocusedTab(session)) : null
}

function agentAddressHash(sessionId: string, stack: AgentAddress): string {
  const base = `#/agent/${encodeURIComponent(sessionId)}`
  // Bare `#/agent/<id>` opens the remembered tab, so spell out the slot tab when another is remembered.
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  const bareOpensSlot = !session || isFirstTab(session, resolveFocusedTab(session))
  const tabId = session && isSlotTabOf(sessionId, stack.tabId) ? session.slot_tab_id : stack.tabId
  const tab =
    isSlotTabOf(sessionId, stack.tabId) && bareOpensSlot
      ? ""
      : `/tab/${encodeURIComponent(tabId)}`
  const terminal =
    stack.terminalId === null ? "" : `/terminal/${encodeURIComponent(stack.terminalId)}`
  return base + tab + terminal
}

function targetHash(route: Route): string {
  const target = route.target
  if (route.stack && target !== null) {
    const sessionId = target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
    if (sessionId !== null) return agentAddressHash(sessionId, route.stack)
  }
  return selectionHash(target)
}

/** Parsed URL route (exported for grammar round-trip tests). */
export interface Route {
  target: SelectedTarget | null
  changes: boolean
  // Mutually exclusive with `changes` when serialized (editor wins).
  editor: { mode: EditorViewMode; path: string | null; view?: EditorViewState } | null
  // Serialized as `?view=theater`; dropped when no pane fills the screen.
  theater: boolean
  // True for whole-tab `#/editor/...` routes rather than in-app `/editor` suffixes.
  standalone: boolean
  stack?: AgentAddress | null
}

const CHANGES_SUFFIX = "/changes"

const EDITOR_SUFFIX = "/editor"

// Try every `/editor` split rightmost-first so a file literally named "editor" still parses.
function parseEditorRoute(hash: string): Route | null {
  let at = hash.length
  while ((at = hash.lastIndexOf(EDITOR_SUFFIX, at - 1)) > 0) {
    const tail = hash.slice(at + EDITOR_SUFFIX.length)
    const tm = tail.match(/^(?:\/(file|diff)\/([^/]+))?$/)
    if (!tm) continue
    const address = parseAddress(hash.slice(0, at))
    if (!address) continue
    const editor = parseEditorSegment(tm[1], tm[2])
    return {
      ...address,
      changes: false,
      editor,
      standalone: false,
      theater: false,
    }
  }
  return null
}

// Parses `#/editor/(agent|terminal|project/.../terminal)/...`; rejects malformed tails outright
// so the normal shell boots and runs route correction instead of mounting an empty editor.
function parseStandaloneEditorRoute(hash: string): Route | null {
  const m = hash.match(
    /^#\/editor\/(agent\/[^/]+|terminal\/[^/]+|project\/[^/]+\/terminal\/[^/]+)(?:\/(file|diff)\/([^/]+))?$/,
  )
  if (!m) return null
  try {
    const target = parseSelectionHash(`#/${m[1]}`)
    if (!target) return null
    const editor = parseEditorSegment(m[2], m[3])
    if (editor === null) return null
    return { target, changes: false, editor, standalone: true, theater: false }
  } catch {
    return null
  }
}

function parseEditorSegment(
  mode: string | undefined,
  encodedPath: string | undefined,
): Route["editor"] {
  if (encodedPath === undefined) return { mode: "file", path: null }
  try {
    const path = decodeURIComponent(encodedPath)
    if (!path) return null
    return { mode: mode as EditorViewMode, path }
  } catch {
    return null
  }
}

/** Parses a URL hash into a `Route`; invalid hashes resolve to home. */
export function parseRoute(rawHash: string): Route {
  // Strip query params first because every position grammar is end-anchored.
  const { hash, params } = splitRouteQuery(rawHash)
  const route = parsePosition(hash)
  if (route.editor !== null) {
    const view = editorViewFromQuery(params, route.editor.mode, route.editor.path)
    if (view !== undefined) return { ...route, editor: { ...route.editor, view } }
    return route
  }
  return queryTheater(params) && theaterSerializable(route)
    ? { ...route, theater: true }
    : route
}

function parsePosition(hash: string): Route {
  const standalone = parseStandaloneEditorRoute(hash)
  if (standalone) return standalone
  const direct = parseAddress(hash)
  if (direct) {
    return { ...direct, changes: false, editor: null, standalone: false, theater: false }
  }
  // Try editor before changes so a file literally named "changes" parses as an editor route.
  const editor = parseEditorRoute(hash)
  if (editor) return editor
  if (hash.endsWith(CHANGES_SUFFIX)) {
    const address = parseAddress(hash.slice(0, -CHANGES_SUFFIX.length))
    if (address) return { ...address, changes: true, editor: null, standalone: false, theater: false }
  }
  return { target: null, changes: false, editor: null, standalone: false, theater: false }
}

/** Serializes a `Route` to its canonical URL hash (inverse of `parseRoute`). */
export function routeHash(route: Route): string {
  const editor = route.editor
  return withRouteQuery(positionHash(route), {
    theater: route.theater && theaterSerializable(route),
    view:
      editor === null || route.target === null
        ? undefined
        : canonicalEditorView(editor.mode, editor.path, editor.view),
  })
}

function positionHash(route: Route): string {
  if (route.standalone && route.editor && route.target !== null) {
    const base = `#/editor${selectionHash(slotTargetFor(route.target)).slice(1)}`
    if (route.editor.path === null) return base
    return `${base}/${route.editor.mode}/${encodeURIComponent(route.editor.path)}`
  }
  const base = targetHash(route)
  if (base === "") return base
  if (route.editor) {
    if (route.editor.path === null) return base + EDITOR_SUFFIX
    return `${base}${EDITOR_SUFFIX}/${route.editor.mode}/${encodeURIComponent(route.editor.path)}`
  }
  if (!route.changes) return base
  return base + CHANGES_SUFFIX
}

// Normalizes agent targets to their slot tab for standalone-editor URLs.
function slotTargetFor(target: SelectedTarget | EditorRoot): SelectedTarget {
  if (target.kind === "terminal") return target
  return {
    kind: "agent",
    sessionId: target.sessionId,
    tabId: slotTabTargetId(target.sessionId),
  }
}

function routeScreen(route: Route): MobileScreen {
  if (!route.target) return "home"
  return route.changes ? "changes" : "terminal"
}

/** Key compared by `syncUrl` to decide history push vs replace (distinct from `mobileScreen`). */
export function routePushKey(route: Route): string {
  return `${routeSubject(route)}|${routeScreen(route)}${route.editor ? "+editor" : ""}${route.standalone ? "+standalone" : ""}`
}

// Back-navigation subject: per tab and per terminal, ignoring typing-focus and layout changes.
function routeSubject(route: Route): string {
  const target = route.target
  if (!target) return ""
  const sessionId = target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
  if (target.kind === "terminal" && sessionId === null) return `terminal:${target.terminalId}`
  if (sessionId === null) return ""
  const stack = route.stack ?? impliedAgentAddress(target)
  const tab = isSlotTabOf(sessionId, stack.tabId) ? "" : stack.tabId
  return `agent:${sessionId}|tab:${tab}|terminal:${stack.terminalId ?? ""}`
}

function impliedAgentAddress(target: SelectedTarget): AgentAddress {
  if (target.kind === "agent") return { tabId: target.tabId, terminalId: null }
  const sessionId = ownerSessionId(target.owner) ?? ""
  return { tabId: slotTabTargetId(sessionId), terminalId: target.terminalId }
}

/** Builds the standalone-editor hash for a root and optional file position. */
export function standaloneEditorHash(
  root: EditorRoot,
  editor: Route["editor"] = null,
): string {
  return routeHash({
    target: slotTargetFor(root),
    changes: false,
    editor: editor ?? { mode: "file", path: null },
    standalone: true,
    theater: false,
  })
}

/** Navigates the current tab into the standalone editor via fragment navigation (used on phones). */
export function openStandaloneEditorInThisTab(
  root: EditorRoot,
  editor: NonNullable<Route["editor"]>,
): void {
  pushHashAfterModals(standaloneEditorHash(root, editor))
}

/** Parent destination hash for the standalone editor's Up control (Changes for agents, terminal otherwise). */
export function standaloneEditorUpHash(root: EditorRoot): string {
  switch (root.kind) {
    case "agent":
      return routeHash({
        target: slotTargetFor(root),
        changes: true,
        editor: null,
        standalone: false,
        theater: false,
      })
    case "terminal":
      return routeHash({
        target: root,
        changes: false,
        editor: null,
        standalone: false,
        theater: false,
      })
    default:
      return assertNever(root)
  }
}

/** Leaves the standalone editor by pushing its parent destination rather than calling `history.back()`. */
export function leaveStandaloneEditor(root: EditorRoot): void {
  pushHashAfterModals(standaloneEditorUpHash(root))
}

// Wait for open modal entries to clear first so Back from the new hash does not land on a menu.
function pushHashAfterModals(hash: string): void {
  if (typeof location === "undefined") return
  const go = () => {
    location.hash = hash
  }
  if (!dropModalEntriesBeforeMove(go)) go()
}

/** Canonical hash for the current store position (exported for routing tests). */
export function screenAddress(): string {
  return routeHash(currentRoute())
}

function currentRoute(): Route {
  const target = state.selectedTarget
  const er = state.editorRoute
  // Omit the editor suffix if its root no longer matches the focused target (e.g. during vanish navigation).
  const editor =
    er !== null && target !== null && sameRoot(editorRootForTarget(target), er.root)
      ? { mode: er.mode, path: er.path, view: er.view }
      : null
  if (target === null && state.routeNotFound?.kind === "terminal") {
    const missing = state.routeNotFound
    return {
      target: { kind: "terminal", terminalId: missing.terminalId, owner: missing.owner },
      changes: false,
      editor: null,
      theater: false,
      standalone: false,
    }
  }
  return {
    target,
    stack: target === null ? null : currentAgentAddress(target),
    changes: state.mobileScreen === "changes",
    editor,
    theater: state.theater,
    standalone: state.standaloneEditor && editor !== null,
  }
}

// Desktop dock addresses include the top provider tab so reload/Back restores it; phones name one part.
function currentAgentAddress(target: SelectedTarget): AgentAddress | null {
  if (target.kind === "agent") return { tabId: target.tabId, terminalId: null }
  if (target.owner.kind !== "session") return null
  const sessionId = target.owner.sessionId
  return {
    tabId: isMobileViewport() ? slotTabIdFor(sessionId) : shownStackTab(sessionId),
    terminalId: target.terminalId,
  }
}

function shownStackTab(sessionId: string): string {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  const shown = state.stackTabs[sessionId] ?? readStackMemory(sessionId).tab
  if (shown !== null && session?.tabs.some((t) => t.id === shown)) return shown
  return slotTabIdFor(sessionId)
}

// Syncs the URL with current state (push on screen change, replace within one screen);
// best-effort because browsers rate-limit History API calls.
function syncUrl(mode?: "replace" | "push"): void {
  if (typeof history === "undefined" || typeof history.replaceState !== "function") {
    return
  }
  // Defer writes while a traversal is in flight so `landTraversal` writes the latest state on arrival.
  if (pendingTraversal !== null) {
    pendingTraversal.newerIntent = true
    pendingTraversal.fallback = undefined
    return
  }
  const next = routeHash(currentRoute())
  const current = currentHash()
  if (current === next) return
  if (dropModalEntriesBeforeWrite(mode)) return
  const url = historyUrlFor(next)
  const movedScreen = movesScreen(mode, next, current)
  const key = positionKey(parseRoute(next))
  try {
    if (mode !== "replace" && movedScreen && typeof history.pushState === "function") {
      const behind = labelCurrentEntry(current)
      const label = { session: PAGE_SESSION, id: nextEntryId++, key, prev: behind }
      history.pushState(entryState(null, next, label), "", url)
      labelledEntryKeys.set(label.id, key)
      cursorMoves += 1
      noteWrittenEntry(next)
      rememberEntryIndex()
      return
    }
    rewriteEntry(next)
  } catch (err) {
    console.warn("[dux] history write refused", err)
  }
}

// Traverses to an adjacent identical entry written by this page (via Navigation API) instead of
// duplicating it, falling back to `replaceState`.
function rewriteEntry(next: string): void {
  const nav = navigationApi()
  const here = nav?.currentEntry
  if (nav && here && !nav.transition) {
    const twin = nav
      .entries()
      .filter((entry) => Math.abs(entry.index - here.index) === 1)
      .sort((a, b) => a.index - b.index)
      .find((entry) => writtenAddresses.get(entry.key) === next)
    if (twin && traverseExactly(nav, twin.key, { newerIntent: true }, () => replaceEntry(next))) {
      return
    }
  }
  replaceEntry(next)
}

function replaceEntry(next: string): void {
  try {
    const key = positionKey(parseRoute(next))
    const own = ownLabel(history.state)
    const label = {
      session: PAGE_SESSION,
      id: own?.id ?? nextEntryId++,
      key,
      prev: own?.prev ?? null,
    }
    history.replaceState(entryState(history.state, next, label), "", historyUrlFor(next))
    labelledEntryKeys.set(label.id, key)
    noteWrittenEntry(next)
    if (landedAt !== null && landedAt.moves === cursorMoves) landedAt.hash = next
  } catch (err) {
    console.warn("[dux] history write refused", err)
  }
}

// Addresses written by this page load, keyed by Navigation API entry key.
const writtenAddresses = new Map<string, string>()

function noteWrittenEntry(address: string): void {
  const here = navigationApi()?.currentEntry
  if (here) writtenAddresses.set(here.key, address)
}

// --- History entry labels ---

// Per-load token (non-secret, works over plain HTTP) to ignore labels from earlier page loads or other tabs.
const PAGE_SESSION = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`

interface EntryLabel {
  session: string
  id: number
  key: string
  prev: { id: number; key: string; navKey?: string } | null
}

let nextEntryId = 1

// Tracks each labelled entry's latest `positionKey` across in-place rewrites.
const labelledEntryKeys = new Map<number, string>()

function positionKey(route: Route): string {
  return `${routePushKey(route)}${route.theater ? "+theater" : ""}`
}

function ownLabel(entryState: unknown): EntryLabel | null {
  if (typeof entryState !== "object" || entryState === null) return null
  const label = (entryState as { duxEntry?: EntryLabel }).duxEntry
  return label?.session === PAGE_SESSION ? label : null
}

function entryState(previous: unknown, route: string, label: EntryLabel): object {
  const base = typeof previous === "object" && previous !== null ? previous : {}
  return { ...base, duxRoute: route, duxEntry: label }
}

function navigationApi(): Navigation | null {
  if (typeof window === "undefined") return null
  const nav = (window as { navigation?: Navigation }).navigation
  if (!nav || typeof nav.traverseTo !== "function" || typeof nav.entries !== "function") {
    return null
  }
  return nav
}

function labelCurrentEntry(current: string): EntryLabel["prev"] {
  const navKey = navigationApi()?.currentEntry?.key || undefined
  const own = ownLabel(history.state)
  if (own) return { id: own.id, key: labelledEntryKeys.get(own.id) ?? own.key, navKey }
  const label = {
    session: PAGE_SESSION,
    id: nextEntryId++,
    key: positionKey(parseRoute(current)),
    prev: null,
  }
  history.replaceState(entryState(history.state, current, label), "", historyUrlFor(current))
  labelledEntryKeys.set(label.id, label.key)
  noteWrittenEntry(current)
  return { id: label.id, key: label.key, navKey }
}

let fallbackWrite = false

// Pending Navigation API traversal: holds deferred state writes (`newerIntent`/`fallback`),
// post-landing callbacks (`then`), or modal-return confirmation (`stay`).
interface PendingTraversal {
  newerIntent: boolean
  stay?: { navKey: string; lost: () => void }
  fallback?: { mode: "replace" | "push" | undefined }
  then?: () => void
}
let pendingTraversal: PendingTraversal | null = null

function fallBackTo(navigate: () => void): void {
  const outer = fallbackWrite
  fallbackWrite = true
  try {
    navigate()
  } finally {
    fallbackWrite = outer
  }
}

// Moves past a gone tab's history entry in the user's traversal direction so Back/Forward stays moving.
function leaveTakenAwayEntry(
  closed: Prose | null,
  agentName: string,
  destination: string,
  fallback: () => void,
): void {
  const quiet = quietLanding
  const say = (where: Prose) => {
    if (!quiet && closed !== null) notifyWarning(prose`${closed} ${where}`)
  }
  const onAgent = prose`You are on ${chip(agentName)}'s first tab.`
  const nav = navigationApi()
  const here = nav?.currentEntry
  if (nav && here && !nav.transition && landing !== "new") {
    const places = nav
      .entries()
      .filter((entry) => writtenAddresses.has(entry.key) && !retiredModalKeys.has(entry.key))
    const go = (entry: NavigationHistoryEntry | undefined, where: Prose): boolean => {
      if (!entry) return false
      walkingPastTo = entry.key
      if (traverseExactly(nav, entry.key, { newerIntent: false }, () => fallBackTo(fallback))) {
        say(where)
        return true
      }
      walkingPastTo = null
      return false
    }
    if (landing === "forward") {
      const ahead = places.find((entry) => entry.index === here.index + 1)
      if (ahead && go(ahead, prose`You moved on to ${placeName(addressOf(ahead.url))}.`)) return
      if (!ahead && destination === addressLeft) {
        const behind = places.find((entry) => entry.index === here.index - 1)
        if (go(behind, prose`There is nothing after it, so you are back on ${chip(agentName)}'s first tab.`)) {
          return
        }
      }
    } else if (destination === addressLeft) {
      const further = places
        .filter((entry) => entry.index < here.index && addressOf(entry.url) !== destination)
        .pop()
      if (further && go(further, prose`You moved on to ${placeName(addressOf(further.url))}.`)) return
    }
  }
  say(onAgent)
  fallBackTo(fallback)
}

function addressShowing(target: SelectedTarget, changes?: boolean): string {
  return routeHash({
    ...currentRoute(),
    target,
    stack: null,
    changes: changes ?? false,
    theater: pendingTheater ?? state.theater,
  })
}

// Suppresses duplicate toast announcements when landing on an entry walked onto by `leaveTakenAwayEntry`.
let walkingPastTo: string | null = null
let quietLanding = false

function addressOf(url: string | null | undefined): string {
  if (!url) return ""
  const at = url.indexOf("#")
  return at === -1 ? "" : url.slice(at)
}

function placeName(address: string): Prose {
  const target = parseRoute(address).target
  if (target === null) return prose`the workspace`
  const sessionId = targetSessionId(target)
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  if (session) return prose`${chip(sessionLabel(session))}`
  return prose`a terminal`
}

function exactlyBehind(nav: Navigation, navKey: string, steps: number): boolean {
  const here = nav.currentEntry
  const target = nav.entries().find((entry) => entry.key === navKey)
  return !!here && !!target && target.index === here.index - steps
}

// Traverses by exact Navigation API key (never relative `history.back()`); returns false if refused.
function traverseExactly(
  nav: Navigation,
  navKey: string,
  pending: PendingTraversal,
  onFail: () => void,
): boolean {
  pendingTraversal = pending
  let committed: Promise<unknown> | undefined
  try {
    committed = nav.traverseTo(navKey).committed
  } catch (err) {
    console.warn("[dux] history traversal refused", err)
  }
  if (committed === undefined) {
    pendingTraversal = null
    return false
  }
  // Same-entry traversals fire no popstate, so settle from `committed` as well.
  committed.then(
    () => {
      if (pendingTraversal !== pending) return
      landTraversal()
      landedAt = {
        key: navigationApi()?.currentEntry?.key ?? null,
        hash: currentHash(),
        moves: cursorMoves,
      }
    },
    () => {
      if (pendingTraversal !== pending) return
      pendingTraversal = null
      scheduleModalReconcile()
      onFail()
    },
  )
  return true
}

function landTraversal(): void {
  const pending = pendingTraversal
  pendingTraversal = null
  scheduleModalReconcile()
  const fallback = pending?.fallback
  if (!pending?.newerIntent) {
    if (!pending?.stay) applyUrlRoute()
  } else if (fallback) fallBackTo(() => syncUrl(fallback.mode))
  else writeNewerIntent()
  pending?.then?.()
}

function writeNewerIntent(): void {
  const landed = parseRoute(currentHash())
  const spine = state.spine
  if (spine !== null && !routeTargetLive(spine, landed)) {
    syncUrl("replace")
    return
  }
  syncUrl(positionKey(landed) === positionKey(currentRoute()) ? "replace" : "push")
}

function routeTargetLive(spine: Spine, route: Route): boolean {
  const target = route.target
  if (target === null) return true
  if (target.kind === "agent") {
    return spine.sessions.some((session) => session.id === target.sessionId)
  }
  return ownerShowsTerminal(spine, target.owner, target.terminalId)
}

function onTraversal(): void {
  // Ignore the duplicate `hashchange` that browsers emit right after `popstate`.
  if (sameLandingAgain()) return
  addressLeft = routeHash(currentRoute())
  const arrivedAt = navigationApi()?.currentEntry?.key ?? null
  quietLanding = walkingPastTo !== null && arrivedAt === walkingPastTo
  walkingPastTo = null
  cursorMoves += 1
  landedAt = { key: navigationApi()?.currentEntry?.key ?? null, hash: currentHash(), moves: cursorMoves }
  const pending = pendingTraversal
  if (pending?.stay && arrivedAt !== pending.stay.navKey) {
    pending.stay.lost()
    if (pending.newerIntent) pending.stay = undefined
    else {
      pendingTraversal = null
      scheduleModalReconcile()
    }
  }
  if (pendingTraversal !== null) landTraversal()
  else if (stepOffRetiredEntry()) return
  else if (!leaveModalEntries() && !stepBackInModalWithoutEntry()) applyUrlRoute()
  rememberEntryIndex()
}

// --- Modal entries ---
// Each open modal pushes a same-URL history entry (Navigation API only) so Back closes it.

interface ModalEntry {
  modalId: number
  // Modal id written into `history.state` (may lag `modalId` if reassigned off-entry).
  labelId: number
  navKey: string
  behindNavKey: string
}

let modalEntries: ModalEntry[] = []
let modalReconcileQueued = false
let modalReturnWaiting = false

// Coalesce modal open/close changes within one commit (e.g. menu closing as its dialog opens).
function scheduleModalReconcile(): void {
  if (modalReconcileQueued) return
  modalReconcileQueued = true
  queueMicrotask(() => {
    modalReconcileQueued = false
    reconcileModalEntries()
  })
}

function modalEntryState(modalId: number): object {
  return { duxRoute: currentHash(), duxModal: { session: PAGE_SESSION, id: modalId } }
}

function parkedOn(entry: ModalEntry, nav: Navigation): boolean {
  if (nav.currentEntry?.key !== entry.navKey) return false
  const state: unknown = history.state
  if (typeof state !== "object" || state === null) return false
  const label = (state as { duxModal?: { session?: unknown; id?: unknown } }).duxModal
  return label?.session === PAGE_SESSION && label.id === entry.labelId
}

function reconcileModalEntries(): void {
  const nav = navigationApi()
  if (nav === null || typeof history === "undefined") return
  if (typeof history.pushState !== "function") return
  if (pendingTraversal !== null || modalReturnWaiting) return
  if (nav.transition) {
    nav.transition.finished.then(scheduleModalReconcile, scheduleModalReconcile)
    return
  }
  const wanted = openModals().filter((modal) => !modal.spent)
  let kept = 0
  while (
    kept < modalEntries.length &&
    kept < wanted.length &&
    modalEntries[kept].modalId === wanted[kept].id
  ) {
    kept += 1
  }
  const stale = modalEntries.slice(kept)
  let fresh = wanted.slice(kept)
  modalEntries = modalEntries.slice(0, kept)
  if (stale.length > 0) {
    const top = stale[stale.length - 1]
    if (!parkedOn(top, nav)) {
      retireModalEntries(stale)
    } else if (stale.length === 1 && fresh.length > 0) {
      // Reuse the slot when one modal closes and another opens in the same commit.
      try {
        history.replaceState(modalEntryState(fresh[0].id), "", historyUrlFor(currentHash()))
        modalEntries.push({ ...top, modalId: fresh[0].id, labelId: fresh[0].id })
        fresh = fresh.slice(1)
      } catch (err) {
        console.warn("[dux] history write refused", err)
        return
      }
    } else if (exactlyBehind(nav, stale[0].behindNavKey, stale.length)) {
      retireModalEntries(stale)
      if (traverseExactly(nav, stale[0].behindNavKey, { newerIntent: false }, () => {})) {
        return
      }
    }
  }
  if (fresh.length > 0 && !userActivated()) {
    // Chrome skips history entries pushed without user activation on Back, which would leave dux.
    spendModals(fresh.map((modal) => modal.id))
    return
  }
  for (const modal of fresh) {
    const behind = nav.currentEntry?.key
    if (!behind) return
    try {
      history.pushState(modalEntryState(modal.id), "", historyUrlFor(currentHash()))
      cursorMoves += 1
    } catch (err) {
      console.warn("[dux] history write refused", err)
      return
    }
    const navKey = nav.currentEntry?.key
    if (!navKey || navKey === behind) return
    modalEntries.push({ modalId: modal.id, labelId: modal.id, navKey, behindNavKey: behind })
    rememberEntryIndex()
  }
}

// Closes modals left behind by Back; returns true when the page stays in place.
function leaveModalEntries(): boolean {
  if (modalEntries.length === 0) return false
  const here = navigationApi()?.currentEntry?.key
  const at = modalEntries.findIndex((entry) => entry.navKey === here)
  if (at === modalEntries.length - 1) return false
  const left = modalEntries.slice(at + 1)
  const stayed = at >= 0 || here === modalEntries[0].behindNavKey
  modalEntries = modalEntries.slice(0, at + 1)
  const held = new Set(closeModals(left.map((entry) => entry.modalId)))
  // Reassign staying modals to the oldest left entries so modal entries stay contiguous.
  const staying = left.filter((entry) => held.has(entry.modalId))
  const kept = staying.map((entry, i) => ({ ...left[i], modalId: entry.modalId }))
  retireModalEntries(left.slice(kept.length))
  if (kept.length === 0) return stayed
  return returnToModalEntries(kept) || stayed
}

// Handles Back for a spent modal that supports internal stepping, returning to the left entry.
function stepBackInModalWithoutEntry(): boolean {
  const nav = navigationApi()
  const here = nav?.currentEntry
  const left = lastEntryKey
  if (!nav || !here || left === null || lastEntryIndex === null) return false
  if (here.index >= lastEntryIndex) return false
  const top = openModals().at(-1)
  if (top === undefined || !top.spent || !top.step()) return false
  // Wait for any active Navigation API transition or `traverseTo` will be refused.
  const attempt = () => {
    if (nav.transition) {
      nav.transition.finished.then(attempt, attempt)
      return
    }
    if (!traverseExactly(nav, left, { newerIntent: false }, applyUrlRoute)) applyUrlRoute()
  }
  attempt()
  return true
}

function returnToModalEntries(kept: readonly ModalEntry[]): boolean {
  const nav = navigationApi()
  const top = kept[kept.length - 1]
  const without = modalEntries
  const giveUp = () => {
    modalEntries = without
    retireModalEntries(kept)
    spendModals(kept.map((entry) => entry.modalId))
  }
  modalEntries = [...without, ...kept]
  const listed = () => nav?.entries().some((entry) => entry.key === top.navKey) ?? false
  if (nav === null || !listed()) {
    giveUp()
    return false
  }
  // Wait for any active Navigation API transition or `traverseTo` will be refused.
  const attempt = () => {
    modalReturnWaiting = false
    if (modalEntries[modalEntries.length - 1] !== top) {
      scheduleModalReconcile()
      return
    }
    if (nav.transition) {
      modalReturnWaiting = true
      nav.transition.finished.then(attempt, attempt)
      return
    }
    const pending = { newerIntent: false, stay: { navKey: top.navKey, lost: giveUp } }
    if (!listed() || !traverseExactly(nav, top.navKey, pending, giveUp)) {
      giveUp()
      scheduleModalReconcile()
    }
  }
  attempt()
  return true
}

function userActivated(): boolean {
  if (typeof navigator === "undefined") return true
  const activation = (navigator as { userActivation?: { isActive?: boolean } }).userActivation
  return activation?.isActive ?? true
}

// Steps off open modal entries before writing a new URL so the modal entry is not stranded in history.
function dropModalEntriesBeforeWrite(mode: "replace" | "push" | undefined): boolean {
  const fallback = fallbackWrite ? { mode } : undefined
  return dropModalEntries({ newerIntent: true, fallback }, () => {
    if (fallback) fallBackTo(() => syncUrl(mode))
    else syncUrl(mode)
  })
}

function dropModalEntriesBeforeMove(then: () => void): boolean {
  return dropModalEntries({ newerIntent: false, then }, then)
}

function dropModalEntries(pending: PendingTraversal, onFail: () => void): boolean {
  if (modalEntries.length === 0) return false
  const nav = navigationApi()
  const dropped = modalEntries
  modalEntries = []
  retireModalEntries(dropped)
  spendModals(openModals().map((modal) => modal.id))
  if (nav === null || nav.transition || !parkedOn(dropped[dropped.length - 1], nav)) {
    return false
  }
  const behind = dropped[0].behindNavKey
  if (!exactlyBehind(nav, behind, dropped.length)) return false
  return traverseExactly(nav, behind, pending, onFail)
}

/** Reloads the page after stepping off any open modal history entries. */
export function reloadLeavingNoModalEntry(): void {
  if (!dropModalEntriesBeforeMove(reloadPage)) reloadPage()
}

// Navigation API keys of closed/dropped modal entries that Forward/Back should skip over.
const retiredModalKeys = new Set<string>()

function retireModalEntries(entries: readonly ModalEntry[]): void {
  for (const entry of entries) retiredModalKeys.add(entry.navKey)
}

let lastEntryIndex: number | null = null
let lastEntryKey: string | null = null

function rememberEntryIndex(): void {
  const nav = navigationApi()
  const here = nav?.currentEntry
  if (here) {
    lastEntryIndex = here.index
    lastEntryKey = here.key
  }
  for (const entry of nav?.entries() ?? []) knownEntryKeys.add(entry.key)
}

// Navigation API keys seen in this load, distinguishing Back/Forward from newly entered URLs.
const knownEntryKeys = new Set<string>()

// Steps past a retired or pre-reload modal entry in the direction of traversal.
function stepOffRetiredEntry(): boolean {
  const nav = navigationApi()
  if (nav === null || nav.transition) return false
  const here = nav.currentEntry
  if (!here) return false
  if (modalEntries.some((entry) => entry.navKey === here.key)) return false
  if (!retiredModalKeys.has(here.key) && !carriesModalLabel(history.state)) return false
  const forward = lastEntryIndex !== null && here.index > lastEntryIndex
  const places = nav
    .entries()
    .filter((entry) => !retiredModalKeys.has(entry.key) && entry.key !== here.key)
  const ahead = places.filter((entry) => entry.index > here.index)
  const behind = places.filter((entry) => entry.index < here.index)
  const nearestAhead = ahead[0]
  const nearestBehind = behind[behind.length - 1]
  const target = forward ? (nearestAhead ?? nearestBehind) : (nearestBehind ?? nearestAhead)
  if (!target) return false
  return traverseExactly(nav, target.key, { newerIntent: false }, () => {})
}

function carriesModalLabel(entryState: unknown): boolean {
  return (
    typeof entryState === "object" &&
    entryState !== null &&
    "duxModal" in (entryState as Record<string, unknown>)
  )
}

// Steps off a modal entry stranded by a page reload (or strips its label if traversal fails).
function recoverFromStrandedModalEntry(): void {
  if (typeof history === "undefined" || !carriesModalLabel(history.state)) return
  const nav = navigationApi()
  const here = nav?.currentEntry
  if (nav && here && !nav.transition) {
    const behind = nav.entries().find((entry) => entry.index === here.index - 1)
    if (behind && behind.url === here.url) {
      retiredModalKeys.add(here.key)
      if (traverseExactly(nav, behind.key, { newerIntent: false }, stripModalLabel)) return
    }
  }
  stripModalLabel()
}

function stripModalLabel(): void {
  if (!carriesModalLabel(history.state)) return
  const rest: Record<string, unknown> = { ...(history.state as Record<string, unknown>) }
  delete rest.duxModal
  try {
    history.replaceState(rest, "", historyUrlFor(currentHash()))
  } catch (err) {
    console.warn("[dux] history write refused", err)
  }
}

function currentHash(): string {
  if (typeof location === "undefined") return ""
  return location.hash ?? ""
}

// Collapses an empty hash to path+search so the URL has no dangling "#".
function historyUrlFor(hash: string): string {
  if (hash !== "") return hash
  if (typeof location === "undefined") return ""
  return (location.pathname ?? "") + (location.search ?? "")
}

function movesScreen(
  mode: "replace" | "push" | undefined,
  next: string,
  current: string,
): boolean {
  if (mode === "push") return true
  return routePushKey(parseRoute(next)) !== routePushKey(parseRoute(current))
}

// Mirrors the current URL into state on traversal without writing the URL back.
function applyUrlRoute(): void {
  let route = parseRoute(currentHash())
  const phoneAddress = phoneEditorAddress(route)
  if (phoneAddress !== null) {
    rewriteEntry(phoneAddress)
    // Traversal onto an adjacent identical entry will apply the route on landing.
    if (currentHash() !== phoneAddress) return
    route = parseRoute(phoneAddress)
  }
  // Flip the standalone surface bit immediately without waiting for the spine.
  if (route.standalone !== state.standaloneEditor) {
    setState({ standaloneEditor: route.standalone })
    refreshAttentionChrome()
  }
  const spine = state.spine
  if (!spine) {
    // Replace the pending boot deep-link with where the browser actually landed.
    pendingDeepLink = route.target
    pendingDeepLinkStack = route.stack ?? null
    pendingDeepLinkChanges = route.changes
    pendingDeepLinkEditor = route.editor
    pendingDeepLinkTheater = route.theater
    return
  }
  if (!route.target) {
    clearEditorStateSilently()
    // Go through `selectSessionRoute` so Back to home disarms any reconnect deep-link.
    selectSessionRoute(null)
    return
  }
  landing = landingKind()
  traversing = landing !== "new"
  try {
    resolveRoute(spine, route)
  } finally {
    traversing = false
    landing = "new"
  }
}

// Rewrites an in-page editor route to the standalone form on phones (where no overlay renders).
function phoneEditorAddress(route: Route): string | null {
  if (!isMobileViewport() || route.standalone) return null
  if (route.editor === null || route.target === null) return null
  return standaloneEditorHash(editorRootForTarget(route.target), route.editor)
}

// Classifies arrival direction; falls back to `ownLabel` when the Navigation API is absent.
function landingKind(): "back" | "forward" | "new" {
  const here = navigationApi()?.currentEntry
  if (!here) return ownLabel(history.state) !== null ? "back" : "new"
  if (!knownEntryKeys.has(here.key)) return "new"
  return lastEntryIndex !== null && here.index > lastEntryIndex ? "forward" : "back"
}

let landing: "back" | "forward" | "new" = "new"

// Last landing entry and cursor-move counter for deduplicating paired popstate/hashchange events.
let landedAt: { key: string | null; hash: string; moves: number } | null = null
let cursorMoves = 0

let addressLeft = ""

function sameLandingAgain(): boolean {
  if (landedAt === null || landedAt.moves !== cursorMoves) return false
  const key = navigationApi()?.currentEntry?.key ?? null
  return key !== null ? key === landedAt.key : currentHash() === landedAt.hash
}

// True during Back/Forward resolution so bare agent hashes open the first tab instead of remembered tab.
let traversing = false

// Clears open editor state and standalone flag without touching the URL.
function clearEditorStateSilently(): void {
  if (
    state.editorTarget === null &&
    state.editorRoute === null &&
    !state.standaloneEditor
  ) {
    return
  }
  setState({ editorTarget: null, editorRoute: null, standaloneEditor: false })
}

// Handles an open editor whose root vanished; returns true when holding dirty tabs open to skip prunes.
function endOpenEditorIfRootGone(spine: Spine): boolean {
  const root = state.editorTarget?.root ?? state.editorRoute?.root ?? null
  if (root === null || rootIsLive(spine, root)) return false
  if (hasDirtyTabForRoot(root)) {
    const key = rootKey(root)
    pruneDeadEditorTabs(liveEditorRootKeys(spine), key)
    if (vanishedEditorAsked !== key) {
      vanishedEditorAsked = key
      setState({ editorTargetGone: root })
    }
    return true
  }
  notifyWarning(vanishedEditorMessage(root))
  return false
}

// Tracks which vanished root already prompted so subsequent spines do not re-ask.
let vanishedEditorAsked: string | null = null

function hasDirtyTabForRoot(root: EditorRoot): boolean {
  const tabs = state.editorTabs[rootKey(root)]
  return tabs !== undefined && tabs.tabs.some((tab) => tab.dirty)
}

function vanishedEditorMessage(root: EditorRoot): string {
  return root.kind === "terminal"
    ? "That terminal closed, so the editor rooted at its directory went with it. \
Nothing unsaved was open. You are back at the workspace."
    : "That agent is gone, so its editor went with it. Nothing unsaved was \
open. You are back at the workspace."
}

/** Discards a vanished editor and returns to home via a fallback replace. */
export function discardVanishedEditor(): void {
  setState({ editorTargetGone: null })
  clearEditorStateSilently()
  fallBackTo(() => selectSessionRoute(null, "replace"))
}

/** Keeps a dirty vanished editor on screen so the user can copy its contents out. */
export function keepVanishedEditor(): void {
  setState({ editorTargetGone: null })
}

// Reconstitutes editor state from a parsed route without writing the URL.
function syncEditorStateFromRoute(spine: Spine, route: Route): void {
  const root =
    route.editor !== null && route.target !== null
      ? editorRootForTarget(route.target)
      : null
  if (route.editor === null || root === null || !rootIsLive(spine, root)) {
    clearEditorStateSilently()
    return
  }
  const mode = editorMode(root, route.editor.mode, route.editor.path)
  const { path } = route.editor
  // Preserve `editorTarget` identity for the same root so `EditorBody` does not remount.
  const editorTarget =
    state.editorTarget !== null && sameRoot(state.editorTarget.root, root)
      ? state.editorTarget
      : { root, initialPath: path, initialMode: mode }
  // Preserve `view` identity when equal so paired popstate/hashchange triggers only one arrival jump.
  const cur = state.editorRoute
  const parsed = canonicalEditorView(mode, path, route.editor.view)
  const view =
    cur !== null && sameRoot(cur.root, root) && cur.path === path && sameEditorView(cur.view, parsed)
      ? cur.view
      : parsed
  setState({ editorTarget, editorRoute: { root, mode, path, view } })
  if (path !== null) editorOpenFile(root, path, { mode })
}

function rootIsLive(spine: Spine, root: EditorRoot): boolean {
  if (root.kind === "agent") {
    return spine.sessions.some((session) => session.id === root.sessionId)
  }
  return spine.terminals.some((terminal) => terminal.id === root.terminalId)
}

function resolveRoute(spine: Spine, route: Route): void {
  if (route.target === null) return
  syncEditorStateFromRoute(spine, route)
  pendingTheater = route.theater
  try {
    resolveRouteTarget(spine, route.target, route.changes, route.stack ?? null, route.editor !== null)
  } finally {
    pendingTheater = undefined
  }
}

// Route theater override consumed by the next selection commit (armed and cleared by `resolveRoute`).
let pendingTheater: boolean | undefined

// Computes the theater field for a selection commit, preferring `pendingTheater` over stored memory.
function theaterPatch(target: SelectedTarget | null): { theater: boolean } {
  const explicit = pendingTheater
  pendingTheater = undefined
  const theater = (() => {
    if (target === null) return false
    const key = theaterMemoryKey(target)
    if (explicit === undefined) return readTheaterMemory(key)
    writeTheaterMemory(key, explicit)
    return explicit
  })()
  return { theater }
}

// Resolves a route target against the spine or sets not-found (leaving the URL intact).
function resolveRouteTarget(
  spine: Spine,
  target: SelectedTarget,
  changes: boolean,
  stack: AgentAddress | null,
  withEditor = false,
): void {
  let sessionId: string
  if (target.kind === "terminal") {
    const owner = target.owner
    switch (owner.kind) {
      case "project":
        applyProjectTerminalDeepLink(
          spine,
          target.terminalId,
          owner.projectId,
          "replace",
          changes,
        )
        return
      case "session":
        sessionId = owner.sessionId
        break
      case "standalone":
        applyStandaloneTerminalDeepLink(
          spine,
          target.terminalId,
          "replace",
          changes,
        )
        return
      default:
        return assertNever(owner)
    }
  } else {
    sessionId = target.sessionId
  }
  const session = spine.sessions.find((s) => s.id === sessionId)
  if (!session) {
    setRouteNotFound(sessionId)
    return
  }
  if (target.kind === "terminal" && !ownerShowsTerminal(spine, target.owner, target.terminalId)) {
    // An editor route targets the agent's worktree, so drop the closed terminal instead of 404ing.
    if (withEditor) {
      const firstTab: SelectedTarget = { kind: "agent", sessionId, tabId: session.slot_tab_id }
      leaveTakenAwayEntry(null, sessionLabel(session), addressShowing(firstTab, changes), () =>
        selectTab(firstTab.sessionId, firstTab.tabId, { persist: false, urlMode: "replace", changes }),
      )
      return
    }
    setTerminalNotFound(target.terminalId, target.owner)
    return
  }
  applyDeepLinkSelection(session, spine, target, "replace", changes, stack)
}

function targetSessionId(target: SelectedTarget): string | null {
  if (target.kind === "agent") return target.sessionId
  return ownerSessionId(target.owner)
}

// Clears a not-found screen when a newer spine contains the missing route target.
function retryRouteNotFound(spine: Spine): void {
  const missing = state.routeNotFound
  if (!missing) return
  const route = parseRoute(currentHash())
  if (!route.target) return
  if (!missingIsBack(spine, missing, route.target)) return
  resolveRoute(spine, route)
}

function missingIsBack(
  spine: Spine,
  missing: RouteNotFound,
  target: SelectedTarget,
): boolean {
  switch (missing.kind) {
    case "agent":
      return (
        targetSessionId(target) === missing.sessionId &&
        spine.sessions.some((s) => s.id === missing.sessionId)
      )
    case "terminal":
      return (
        target.kind === "terminal" &&
        target.terminalId === missing.terminalId &&
        ownerHasTerminal(spine.terminals, missing.owner, missing.terminalId)
      )
    default:
      return assertNever(missing)
  }
}

function setRouteNotFound(sessionId: string): void {
  setState(
    withTheaterLayout({
      selectedTarget: null,
      selectedSessionId: null,
      changes: emptyChanges(),
      mobileScreen: "home",
      theater: false,
      routeNotFound: { kind: "agent", sessionId },
      ...notFoundEditorPatch(),
    }),
  )
}

function setTerminalNotFound(terminalId: string, owner: TerminalOwnerRef): void {
  setState(
    withTheaterLayout({
      selectedTarget: null,
      selectedSessionId: null,
      changes: emptyChanges(),
      mobileScreen: "home",
      theater: false,
      routeNotFound: { kind: "terminal", terminalId, owner },
      ...notFoundEditorPatch(),
    }),
  )
}

// Closes the in-app editor on not-found; standalone editor tabs render their own not-found state.
function notFoundEditorPatch(): Partial<DuxState> {
  return state.standaloneEditor ? {} : { editorTarget: null, editorRoute: null }
}

// One-shot boot URL route resolved against the first spine (overwritten if popstate beats it).
const bootRoute: Route =
  typeof location !== "undefined"
    ? parseRoute(location.hash ?? "")
    : { target: null, changes: false, editor: null, standalone: false, theater: false }
let pendingDeepLink: SelectedTarget | null = bootRoute.target
let pendingDeepLinkStack: AgentAddress | null = bootRoute.stack ?? null
let pendingDeepLinkChanges = bootRoute.changes
let pendingDeepLinkEditor = bootRoute.editor
let pendingDeepLinkTheater = bootRoute.theater

function applyDeepLinkSelection(
  session: Spine["sessions"][number],
  spine: Spine,
  target: SelectedTarget,
  urlMode?: "replace",
  changes?: boolean,
  stack?: AgentAddress | null,
): void {
  if (target.kind === "terminal") {
    const terminal = target
    matchOwner(target.owner, {
      session: (owner) => {
        // A closing one is selected too, and shows its closing card.
        if (ownerShowsTerminal(spine, owner, terminal.terminalId)) {
          selectAgentAddress(session, terminal.terminalId, stack?.tabId ?? null, urlMode, changes)
          return
        }
        setTerminalNotFound(terminal.terminalId, owner)
        syncUrl("replace")
      },
      // Project and standalone terminals resolve before reaching this function.
      project: () => {},
      standalone: () => {},
    })
    return
  }
  if (
    !isFirstTab(session, target.tabId) &&
    (session.tabs.some((t) => t.id === target.tabId) ||
      closingTabOf(session, target.tabId) !== undefined)
  ) {
    // `persist: false` so following a link does not overwrite the shared
    // remembered tab; a closing tab shows its closing card.
    selectTab(target.sessionId, target.tabId, { persist: false, urlMode, changes })
    return
  }
  if (!isFirstTab(session, target.tabId) && !isSlotTabOf(target.sessionId, target.tabId)) {
    const firstTab: SelectedTarget = {
      kind: "agent",
      sessionId: target.sessionId,
      tabId: session.slot_tab_id,
    }
    leaveTakenAwayEntry(
      prose`That tab has closed, so its place in your history is gone.`,
      sessionLabel(session),
      addressShowing(firstTab, changes),
      () =>
        selectTab(target.sessionId, session.slot_tab_id, {
          persist: false,
          urlMode: "replace",
          changes,
        }),
    )
    return
  }
  // An explicit slot-tab id or traversal opens the slot tab; bare agent links use the remembered tab.
  if (traversing || isFirstTab(session, target.tabId)) {
    selectTab(target.sessionId, session.slot_tab_id, { persist: false, urlMode, changes })
    return
  }
  selectSessionRoute(target.sessionId, urlMode, changes)
}

function selectAgentAddress(
  session: Spine["sessions"][number],
  terminalId: string,
  tabId: string | null,
  urlMode?: "replace",
  changes?: boolean,
): void {
  const sessionId = session.id
  const tab =
    tabId !== null && session.tabs.some((t) => t.id === tabId) ? tabId : session.slot_tab_id
  writeStackMemory(sessionId, { tab })
  selectTerminal(terminalId, { kind: "session", sessionId }, {
    urlMode,
    changes,
    extra: { stackTabs: { ...state.stackTabs, [sessionId]: tab } },
  })
}

function restoreDeepLink(spine: Spine): void {
  const link = pendingDeepLink
  if (!link) return
  pendingDeepLink = null
  if (phoneEditorAddress(parseRoute(currentHash())) !== null) {
    applyUrlRoute()
    return
  }
  resolveRoute(spine, {
    target: link,
    stack: pendingDeepLinkStack,
    changes: pendingDeepLinkChanges,
    editor: pendingDeepLinkEditor,
    standalone: state.standaloneEditor,
    theater: pendingDeepLinkTheater,
  })
}

function applyProjectTerminalDeepLink(
  spine: Spine,
  terminalId: string,
  projectId: string,
  urlMode?: "replace",
  changes?: boolean,
): void {
  const owner: TerminalOwnerRef = { kind: "project", projectId }
  if (
    spine.projects.some((p) => p.id === projectId) &&
    ownerShowsTerminal(spine, owner, terminalId)
  ) {
    selectTerminal(terminalId, owner, { urlMode, changes })
    return
  }
  setTerminalNotFound(terminalId, owner)
}

function applyStandaloneTerminalDeepLink(
  spine: Spine,
  terminalId: string,
  urlMode?: "replace",
  changes?: boolean,
): void {
  const owner: TerminalOwnerRef = { kind: "standalone" }
  if (ownerShowsTerminal(spine, owner, terminalId)) {
    selectTerminal(terminalId, owner, { urlMode, changes })
    return
  }
  setTerminalNotFound(terminalId, owner)
}

// Re-armed on socket reconnect so a transient `detached` eject restores once the agent is `active`.
interface ReconnectDeepLink {
  target: SelectedTarget
  stack: AgentAddress | null
  changes: boolean
  armedAt: number
}
let reconnectDeepLink: ReconnectDeepLink | null = null

// Window from the latest reconnect open before giving up on a stuck resume.
const RECONNECT_DEEPLINK_TTL_MS = 60_000

// Distinguishes `ejectSelectionForReconnect` from user-initiated home navigation.
let lastClearWasReconnectEject = false

function armReconnectDeepLink(): void {
  if (typeof location === "undefined") {
    reconnectDeepLink = null
    return
  }
  // Use `parseRoute` so `/changes` suffixes are preserved instead of parsing as null.
  const route = parseRoute(location.hash ?? "")
  if (route.target) {
    reconnectDeepLink = {
      target: route.target,
      stack: route.stack ?? null,
      changes: route.changes,
      armedAt: Date.now(),
    }
    return
  }
  // Keep an unexpired intent alive across repeat drops after our transient eject cleared the hash.
  if (
    reconnectDeepLink &&
    Date.now() - reconnectDeepLink.armedAt <= RECONNECT_DEEPLINK_TTL_MS
  ) {
    reconnectDeepLink = { ...reconnectDeepLink, armedAt: Date.now() }
    return
  }
  reconnectDeepLink = null
}

function restoreReconnectDeepLink(spine: Spine): void {
  const armed = reconnectDeepLink
  if (!armed) return
  const armedTarget = armed.target
  if (armedTarget.kind === "agent") {
    restoreSessionScopedReconnect(spine, armed, armedTarget.sessionId)
    return
  }
  const terminal = armedTarget
  matchOwner(terminal.owner, {
    session: (owner) =>
      restoreSessionScopedReconnect(spine, armed, owner.sessionId),
    project: (owner) =>
      restoreAgentlessTerminalReconnect(spine, armed, terminal.terminalId, owner),
    standalone: (owner) =>
      restoreAgentlessTerminalReconnect(spine, armed, terminal.terminalId, owner),
  })
}

function restoreAgentlessTerminalReconnect(
  spine: Spine,
  armed: ReconnectDeepLink,
  terminalId: string,
  owner: Exclude<TerminalOwnerRef, { kind: "session" }>,
): void {
  const sel = state.selectedSessionId
  const cur = state.selectedTarget
  if (cur?.kind === "terminal" && cur.terminalId === terminalId) {
    reconnectDeepLink = null
    return
  }
  if (sel !== null || cur !== null) {
    reconnectDeepLink = null
    return
  }
  if (!lastClearWasReconnectEject) {
    reconnectDeepLink = null
    return
  }
  if (Date.now() - armed.armedAt > RECONNECT_DEEPLINK_TTL_MS) {
    reconnectDeepLink = null
    return
  }
  const ownerStillThere =
    owner.kind === "project"
      ? spine.projects.some((p) => p.id === owner.projectId)
      : true
  const exists =
    ownerStillThere && ownerHasTerminal(spine.terminals, owner, terminalId)
  if (!exists) return // keep waiting within the TTL (the spine may lag)
  selectTerminal(terminalId, owner, {
    urlMode: "replace",
    changes: armed.changes,
  })
  reconnectDeepLink = null
}

function restoreSessionScopedReconnect(
  spine: Spine,
  armed: ReconnectDeepLink,
  armedSessionId: string,
): void {
  const sel = state.selectedSessionId
  if (sel !== null && sel !== armedSessionId) {
    reconnectDeepLink = null
    return
  }
  if (sel === null && !lastClearWasReconnectEject) {
    reconnectDeepLink = null
    return
  }
  if (Date.now() - armed.armedAt > RECONNECT_DEEPLINK_TTL_MS) {
    reconnectDeepLink = null
    return
  }
  const session = spine.sessions.find((s) => s.id === armedSessionId)
  if (!session) {
    reconnectDeepLink = null
    return
  }
  // Wait for `active` so restoring does not ping-pong with the detached eject.
  if (session.status !== "active") return
  if (sel !== armedSessionId) {
    applyDeepLinkSelection(
      session,
      spine,
      armed.target,
      "replace",
      armed.changes,
      armed.stack,
    )
  }
  reconnectDeepLink = null
}

/** Selects an agent session (restoring its remembered tab or phone view) and releases `endedInViewTab`. */
export function selectSession(id: string | null): void {
  const extra = id === null ? undefined : { endedInViewTab: null }
  const session = id === null ? undefined : state.spine?.sessions.find((s) => s.id === id)
  const phoneTerminal = session === undefined ? null : phoneOpeningTerminal(session)
  if (id !== null && phoneTerminal !== null) {
    selectTerminal(phoneTerminal, { kind: "session", sessionId: id }, { extra })
    return
  }
  selectSessionRoute(id, undefined, undefined, extra)
}

function screenPatch(changes?: boolean): { mobileScreen: MobileScreen } | object {
  return changes ? { mobileScreen: "changes" as const } : {}
}

// Closes any open editor whose root does not match `target` in the same commit as the selection.
function editorSelectionPatch(target: SelectedTarget | null): Partial<DuxState> {
  const openRoot = state.editorRoute?.root ?? state.editorTarget?.root ?? null
  if (openRoot === null) return {}
  if (target !== null && sameRoot(editorRootForTarget(target), openRoot)) return {}
  return { editorTarget: null, editorRoute: null, standaloneEditor: false }
}

function selectSessionRoute(
  id: string | null,
  urlMode?: "replace",
  changes?: boolean,
  extra?: Partial<DuxState>,
): void {
  lastClearWasReconnectEject = false
  const prev = state.selectedSessionId
  if (id === null) {
    clearSelection(urlMode, extra)
    return
  }
  const session = state.spine?.sessions.find((s) => s.id === id)
  const focusedTab = session ? resolveFocusedTab(session) : null
  if (session && focusedTab !== null && !isFirstTab(session, focusedTab)) {
    selectTab(id, focusedTab, { urlMode, changes, extra })
    return
  }
  const slotTab = session ? session.slot_tab_id : slotTabTargetId(id)
  setState(
    withTheaterLayout({
      selectedTarget: { kind: "agent", sessionId: id, tabId: slotTab },
      selectedSessionId: id,
      ...theaterPatch({ kind: "agent", sessionId: id, tabId: slotTab }),
      changes: prev === id ? state.changes : loadingChanges(id),
      ...editorSelectionPatch({ kind: "agent", sessionId: id, tabId: slotTab }),
      ...screenPatch(changes),
      // Applied last so `withTheaterLayout` sees any theater override in `extra`.
      ...(extra ?? {}),
    }),
  )
  syncUrl(urlMode)
}

function phoneOpeningTerminal(session: SessionView): string | null {
  if (!isMobileViewport()) return null
  const dock = dockTerminalIds(session.id)
  const memory = readStackMemory(session.id)
  const agentStopped = session.status !== "active"
  const view = resolvePhoneView({
    terminalCount: dock.length,
    addressNamesTerminal: false,
    agentStopped,
    anyTerminalRunning: dock.length > 0,
    remembered: memory.view,
  })
  if (view !== "terminals") return null
  return lastShownTerminal(session.id, dock)
}

function lastShownTerminal(sessionId: string, dock: string[]): string | null {
  return resolveStackOpening({
    addressTerminal: null,
    rememberedTerminal: state.stackTerminals[sessionId] ?? readStackMemory(sessionId).terminal,
    rememberedLayout: null,
    dockTerminals: dock,
    agentStopped: false,
    anyTerminalRunning: dock.length > 0,
  }).activeTerminal
}

/** Switches between an agent's provider tab and its dock terminal on mobile. */
export function switchPhonePart(sessionId: string): void {
  const target = state.selectedTarget
  if (target?.kind === "terminal" && target.owner.kind === "session") {
    selectTab(sessionId, shownStackTab(sessionId), { persist: false })
    return
  }
  // A dock whose every terminal is closing opens on a closing one's card.
  const open = dockTerminalIds(sessionId)
  const terminal = lastShownTerminal(
    sessionId,
    open.length > 0
      ? open
      : dockClosingTerminals(closingTerminalsOf(state.spine), sessionId).map((t) => t.id),
  )
  if (terminal === null) return
  selectTerminal(terminal, { kind: "session", sessionId })
}

function clearSelection(urlMode?: "replace", extra?: Partial<DuxState>): void {
  setState(
    withTheaterLayout({
      selectedTarget: null,
      selectedSessionId: null,
      theater: false,
      changes: emptyChanges(),
      ...editorSelectionPatch(null),
      ...(extra ?? {}),
    }),
  )
  syncUrl(urlMode)
}

/** Transiently clears selection during a reconnect so `restoreReconnectDeepLink` can restore it. */
export function ejectSelectionForReconnect(): void {
  selectSessionRoute(null, "replace")
  lastClearWasReconnectEject = true
}

/** Holds a cleanly exited first tab idle on screen, or ejects if a reconnect is settling. */
export function settleSlotTabExit(sessionId: string, tabId: string): void {
  if (reconnectArmedFor(sessionId)) {
    ejectSelectionForReconnect()
    return
  }
  const target = state.selectedTarget
  if (target?.kind !== "agent" || target.tabId !== tabId) return
  setState({ endedInViewTab: tabId })
}

function reconnectArmedFor(sessionId: string): boolean {
  const armed = reconnectDeepLink
  if (!armed) return false
  if (Date.now() - armed.armedAt > RECONNECT_DEEPLINK_TTL_MS) return false
  const target = armed.target
  const armedSession =
    target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
  return armedSession === sessionId
}

/** Selects an agent tab and persists focus to the server unless `opts.persist === false`. */
export function selectTab(
  sessionId: string,
  tabId: string,
  opts?: {
    persist?: boolean
    urlMode?: "replace"
    changes?: boolean
    extra?: Partial<DuxState>
  },
): void {
  const prev = state.selectedSessionId
  setState(
    withTheaterLayout({
      selectedTarget: { kind: "agent", sessionId, tabId },
      selectedSessionId: sessionId,
      ...theaterPatch({ kind: "agent", sessionId, tabId }),
      changes: prev === sessionId ? state.changes : loadingChanges(sessionId),
      ...editorSelectionPatch({ kind: "agent", sessionId, tabId }),
      ...screenPatch(opts?.changes),
      ...(opts?.extra ?? {}),
    }),
  )
  syncUrl(opts?.urlMode)
  if (opts?.persist === false) return
  persistFocusedTab(sessionId, isSlotTabOf(sessionId, tabId) ? null : tabId)
}

/** User tab-strip click: selects the tab and releases any `endedInViewTab` hold. */
export function clickTab(sessionId: string, tabId: string): void {
  selectTab(sessionId, tabId, { extra: { endedInViewTab: null } })
}

// Tracks latest focus-tab PUT per session so out-of-order replies re-issue the final click.
const focusPutIntent = new Map<
  string,
  { generation: number; tabId: string | null }
>()

function persistFocusedTab(sessionId: string, tabId: string | null): void {
  const generation = (focusPutIntent.get(sessionId)?.generation ?? 0) + 1
  focusPutIntent.set(sessionId, { generation, tabId })
  fireFocusedTabPut(sessionId, tabId, generation)
}

function fireFocusedTabPut(
  sessionId: string,
  tabId: string | null,
  generation: number,
): void {
  void tabsApi.setFocusedTab(sessionId, tabId).then(() => {
    const latest = focusPutIntent.get(sessionId)
    if (!latest) return
    if (shouldRefireFocusPut(latest, { generation, tabId })) {
      fireFocusedTabPut(sessionId, latest.tabId, latest.generation)
    }
  })
}

/** Selects a terminal; session-owned terminals keep their parent session's changes subscription. */
export function selectTerminal(
  terminalId: string,
  owner: TerminalOwnerRef,
  opts?: {
    urlMode?: "replace"
    changes?: boolean
    extra?: Partial<DuxState>
  },
): void {
  const prev = state.selectedSessionId
  const sessionId = ownerSessionId(owner)
  // Read from the row cache rather than the spine, which may not list a newly added tab yet.
  const rowId = terminalRowOf(terminalId)
  if (rowId !== null) lastShownRowTab.set(rowId, terminalId)
  setState(
    withTheaterLayout({
      selectedTarget: { kind: "terminal", terminalId, owner },
      selectedSessionId: sessionId,
      ...theaterPatch({ kind: "terminal", terminalId, owner }),
      changes:
        sessionId === null
          ? emptyChanges()
          : prev === sessionId
            ? state.changes
            : loadingChanges(sessionId),
      ...editorSelectionPatch({ kind: "terminal", terminalId, owner }),
      ...screenPatch(opts?.changes),
      ...(sessionId === null ? {} : dockTerminalPatch(sessionId, terminalId)),
      ...(opts?.extra ?? {}),
    }),
  )
  syncUrl(opts?.urlMode)
}

function dockTerminalPatch(sessionId: string, terminalId: string): Partial<DuxState> {
  writeStackMemory(sessionId, { terminal: terminalId })
  const stackTerminals = { ...state.stackTerminals, [sessionId]: terminalId }
  const dock = dockTerminalIds(sessionId)
  // An empty dock resolves its initial layout like an arrival.
  const current =
    sessionId === state.selectedSessionId && dock.some((id) => id !== terminalId)
      ? state.stackLayouts[sessionId]
      : undefined
  let layout: ComputerLayout
  if (current === undefined) {
    const session = state.spine?.sessions.find((s) => s.id === sessionId)
    layout = resolveStackOpening({
      addressTerminal: terminalId,
      rememberedTerminal: null,
      rememberedLayout: readStackMemory(sessionId).layout,
      dockTerminals: dock.includes(terminalId) ? dock : [...dock, terminalId],
      agentStopped: session !== undefined && session.status !== "active",
      anyTerminalRunning: true,
    }).layout
  } else {
    layout = current === "agent" ? "split" : current
  }
  return { stackTerminals, stackLayouts: { ...state.stackLayouts, [sessionId]: layout } }
}

function dockTerminalIds(sessionId: string): string[] {
  const own = terminalsForOwner(state.spine?.terminals ?? [], { kind: "session", sessionId })
    .sort((a, b) => a.sort_order - b.sort_order)
  const order = state.pendingTerminalOrder
  return (order ? reorderById(own, order) : own).map((t) => t.id)
}

/** Persists a user-chosen stack layout and shifts typing focus if it folds away the active part. */
export function setStackLayout(sessionId: string, layout: ComputerLayout): void {
  if (state.stackLayouts[sessionId] === layout) return
  holdLayoutForGesture(0)
  writeStackMemory(sessionId, { layout })
  const stackLayouts = { ...state.stackLayouts, [sessionId]: layout }
  const typing = typingAfterLayout(sessionId, stackLayouts)
  const moved = typing === null ? null : stackPartPatch(sessionId, typing)
  setState({ stackLayouts, ...(moved ?? {}) })
  if (moved !== null) fallBackTo(() => syncUrl("replace"))
}

function typingAfterLayout(
  sessionId: string,
  stackLayouts: DuxState["stackLayouts"],
): string | null {
  const target = state.selectedTarget
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  if (target === null || session === undefined || state.selectedSessionId !== sessionId) return null
  if (isMobileViewport()) return null
  return agentStackModel({
    target,
    session,
    terminals: state.spine?.terminals ?? [],
    closingTerminals: state.spine?.closing_terminals,
    stackLayouts,
    stackTerminals: state.stackTerminals,
    stackTabs: state.stackTabs,
    memory: readStackMemory(sessionId),
    startedDormantTabs: state.startedDormantTabs,
    pendingSlotTab: state.pendingSlotTab,
    endedInViewTab: state.endedInViewTab,
    pendingTerminalOrder: state.pendingTerminalOrder,
    alwaysShowTabStrip: state.bootstrap?.always_show_tab_strip ?? false,
    theater: state.theater,
  }).typingPtyId
}

/** Latches the initial opening layout in memory (without persisting to device preferences). */
export function settleStackOpening(sessionId: string, layout: ComputerLayout): void {
  if (sessionId !== state.selectedSessionId) return
  if (state.stackLayouts[sessionId] !== undefined) return
  setState({ stackLayouts: { ...state.stackLayouts, [sessionId]: layout } })
}

/** Moves typing focus within an agent's stack and rewrites the URL in place. */
export function chooseStackPart(sessionId: string, ptyId: string): void {
  const patch = stackPartPatch(sessionId, ptyId)
  if (patch === null) return
  setState(patch)
  fallBackTo(() => syncUrl("replace"))
}

function stackPartPatch(sessionId: string, ptyId: string): Partial<DuxState> | null {
  const cur = state.selectedTarget
  if (cur?.kind === "terminal" && cur.terminalId === ptyId) return null
  if (cur?.kind === "agent" && cur.tabId === ptyId) return null
  const isDockTerminal = dockTerminalIds(sessionId).includes(ptyId)
  if (isDockTerminal) writeStackMemory(sessionId, { terminal: ptyId })
  return {
    selectedTarget: isDockTerminal
      ? { kind: "terminal", terminalId: ptyId, owner: { kind: "session", sessionId } }
      : { kind: "agent", sessionId, tabId: ptyId },
    ...(isDockTerminal ? { stackTerminals: { ...state.stackTerminals, [sessionId]: ptyId } } : {}),
  }
}

/** Reconciles the typing target in state without writing the URL or disturbing modal history. */
export function reconcileStackPart(sessionId: string, ptyId: string): void {
  setState(stackPartPatch(sessionId, ptyId) ?? {})
}

/** Starts a stopped agent's first tab and restores its remembered (or split) stack layout. */
export function startStoppedAgent(sessionId: string, tabId: string): Promise<void> {
  setStackLayout(sessionId, layoutOnStart(readStackMemory(sessionId).layout))
  return startDormantTab(sessionId, tabId)
}

function dockNeighbour(
  before: readonly TerminalView[],
  pendingOrder: string[] | null,
  now: readonly TerminalView[],
  sessionId: string,
  closedId: string,
): string | null {
  const own = (list: readonly TerminalView[]) =>
    terminalsForOwner(list, { kind: "session", sessionId })
      .sort((a, b) => a.sort_order - b.sort_order)
  const drawn = own(before)
  const order = (pendingOrder ? reorderById(drawn, pendingOrder) : drawn).map((t) => t.id)
  const alive = new Set(own(now).map((t) => t.id))
  const at = order.indexOf(closedId)
  if (at === -1) return null
  for (const id of [...order.slice(at + 1), ...order.slice(0, at).reverse()]) {
    if (alive.has(id)) return id
  }
  return null
}

function terminalRowNeighbour(
  before: readonly TerminalView[],
  now: readonly TerminalView[],
  closedId: string,
): string | null {
  const rowId = before.find((t) => t.id === closedId)?.row?.id
  if (rowId === undefined) return null
  const order = terminalRowTabs(before, rowId, state.pendingRowTabOrder).map((t) => t.id)
  const alive = new Set(now.map((t) => t.id))
  const at = order.indexOf(closedId)
  for (const id of [...order.slice(at + 1), ...order.slice(0, at).reverse()]) {
    if (alive.has(id)) return id
  }
  return null
}

function showAgentAfterDock(spine: Spine, sessionId: string): void {
  const session = spine.sessions.find((s) => s.id === sessionId)
  if (session === undefined) return
  const shown = state.stackTabs[sessionId]
  const tabId =
    shown !== undefined && session.tabs.some((t) => t.id === shown)
      ? shown
      : session.slot_tab_id
  selectTab(sessionId, tabId, { urlMode: "replace", persist: false })
}

/** Spawns a companion terminal for a session and selects it immediately from the 201 response. */
export function createTerminal(sessionId: string): Promise<void> {
  const appliedAtStart = workspaceApplies
  return terminalsApi
    .create(sessionId)
    .then(async (created) => {
      const id = created.terminal_id
      // If a spine landed mid-create without this terminal, check the live list before selecting it.
      if (workspaceApplies !== appliedAtStart && !spineListsTerminal(state.spine?.terminals, id)) {
        const live = await terminalsApi.list().catch(() => null)
        if (Array.isArray(live) && !live.some((t) => t.id === id)) {
          notifyWarning(
            "The new terminal ended before it opened, so you are still where you were. Its shell may have exited at once; check the agent's environment and try again.",
          )
          return
        }
      }
      createdTerminalsNotYetListed.add(id)
      selectTerminal(id, { kind: "session", sessionId })
    })
    .catch((e) =>
      notifyError(
        errorText(e, "Could not create the terminal."),
      ),
    )
}

/** Spawns a project-owned terminal at the project root and selects it. */
export function createProjectTerminal(projectId: string): Promise<void> {
  return terminalsApi
    .createForProject(projectId)
    .then((created) => {
      noteCreatedRow(created)
      createdTerminalsNotYetListed.add(created.terminal_id)
      selectTerminal(created.terminal_id, { kind: "project", projectId })
    })
    .catch((e) =>
      notifyError(
        errorText(e, "Could not create the project terminal."),
      ),
    )
}

/** Spawns a standalone terminal in the user's home directory and selects it. */
export function createStandaloneTerminal(): Promise<void> {
  return terminalsApi
    .createStandalone()
    .then((created) => {
      noteCreatedRow(created)
      createdTerminalsNotYetListed.add(created.terminal_id)
      selectTerminal(created.terminal_id, { kind: "standalone" })
    })
    .catch((e) =>
      notifyError(
        errorText(e, "Could not create the standalone terminal."),
      ),
    )
}

function noteCreatedRow(created: { terminal_id: string; row_id?: string }): void {
  if (created.row_id !== undefined) noteTerminalRow(created.terminal_id, created.row_id)
}

// Newly created terminals not yet seen in a workspace document, preventing a stale spine from pruning them.
const createdTerminalsNotYetListed = new Set<string>()

function checkCreatedTerminalStillRuns(terminalId: string): void {
  terminalsApi.list().then(
    (live) => {
      if (!Array.isArray(live) || live.some((t) => t.id === terminalId)) return
      if (!createdTerminalsNotYetListed.delete(terminalId)) return
      const spine = state.spine
      const target = state.selectedTarget
      if (spine === null || target?.kind !== "terminal" || target.terminalId !== terminalId) return
      pruneSelectionIfGone(
        spine,
        spine.sessions,
        spine.terminals,
        closingTerminalsOf(spine),
        state.pendingTerminalOrder,
      )
    },
    () => {},
  )
}

/** Adds a tab to a terminal row and selects it. */
export function addTerminalRowTab(rowId: string, owner: TerminalOwnerRef): void {
  if (state.addRowTabInFlight.includes(rowId)) return
  setState({ addRowTabInFlight: [...state.addRowTabInFlight, rowId] })
  const settled = () =>
    setState({ addRowTabInFlight: state.addRowTabInFlight.filter((r) => r !== rowId) })
  terminalsApi
    .addRowTab(rowId)
    .then((created) => {
      settled()
      noteTerminalRow(created.terminal_id, created.row_id ?? rowId)
      createdTerminalsNotYetListed.add(created.terminal_id)
      selectTerminal(created.terminal_id, owner)
    })
    .catch((e) => {
      settled()
      notifyError(errorText(e, "Could not add a tab to the terminal."))
    })
}

export type PendingRowTabOrder = PendingTabOrder

/** Optimistically reorders a terminal row's tabs until confirmed by the server. */
export function reorderTerminalRow(rowId: string, orderedIds: string[]): void {
  const entry: PendingRowTabOrder = { ids: orderedIds, answered: null }
  setState({ pendingRowTabOrder: { ...state.pendingRowTabOrder, [rowId]: entry } })
  terminalsApi.reorderRow(rowId, orderedIds).then(
    (reordered) => {
      if (state.pendingRowTabOrder[rowId] !== entry) return
      const minRev = reordered?.min_workspace_rev ?? null
      // Drop the overlay immediately if a workspace at or past `minRev` already landed.
      if (minRev !== null && appliedWorkspaceRev !== null && appliedWorkspaceRev >= minRev) {
        const { [rowId]: _dropped, ...rest } = state.pendingRowTabOrder
        setState({ pendingRowTabOrder: rest })
        return
      }
      setState({
        pendingRowTabOrder: {
          ...state.pendingRowTabOrder,
          [rowId]: { ids: orderedIds, answered: { seq: loadWorkspaceSeq, minRev } },
        },
      })
    },
    (e) => {
      if (state.pendingRowTabOrder[rowId] === entry) {
        const { [rowId]: _dropped, ...rest } = state.pendingRowTabOrder
        setState({ pendingRowTabOrder: rest })
      }
      notifyError(errorNotice(e, "Could not reorder the terminal's tabs."))
    },
  )
}

export function openDeleteTerminalRow(rowId: string): void {
  setState({ deleteTerminalRowTarget: rowId })
}

export function closeDeleteTerminalRow(): void {
  setState({ deleteTerminalRowTarget: null })
}

/** Closes every tab of a terminal row in one request; `forceStop` force-stops
 * its tabs already closing along with it. */
export function deleteTerminalRow(
  rowId: string,
  accepted: readonly string[] | null = null,
  forceStop = false,
): Promise<ConfirmAnswer> {
  const live = (state.spine?.terminals ?? []).filter((t) => t.row?.id === rowId).map((t) => t.id)
  return closedHere(
    live,
    confirmedChange(terminalsApi.removeRow(rowId, accepted, forceStop).then(tellAccepted), "close the terminal", {
      "terminal-row": terminalRowNamed(rowId),
    }),
  )
}

// Terminals and tabs this page closed that the workspace still shows open: the
// push that shows one closing moves the view off it, where a close from
// elsewhere leaves it on the closing card.
const closedHereIds = new Set<string>()

/** Notes `ids` as closed here, and forgets them when dux did not take the close. */
function closedHere(ids: readonly string[], answer: Promise<ConfirmAnswer>): Promise<ConfirmAnswer> {
  for (const id of ids) closedHereIds.add(id)
  return answer.then((outcome) => {
    if (outcome.kind !== "went") for (const id of ids) closedHereIds.delete(id)
    return outcome
  })
}

/** Forgets the closes the workspace shows no longer open: the selection has
 * moved off them, so a link or Back to one later stays on its card. */
function forgetSettledCloses(spine: Spine): void {
  const open = new Set([
    ...spine.terminals.map((t) => t.id),
    ...spine.sessions.flatMap((s) => s.tabs.map((t) => t.id)),
  ])
  for (const id of [...closedHereIds]) if (!open.has(id)) closedHereIds.delete(id)
}

/** Whether `owner` has terminal `terminalId` open or closing; a closing one is
 * selected to show its closing card. */
function ownerShowsTerminal(spine: Spine, owner: TerminalOwnerRef, terminalId: string): boolean {
  return (
    ownerHasTerminal(spine.terminals, owner, terminalId) ||
    closingTerminalsOf(spine).some((t) => t.id === terminalId && sameOwner(t.owner, owner))
  )
}

export function openForceStopClosing(target: ForceStopClosingTarget): void {
  setState({
    forceStopClosingTarget:
      target.kind === "row" ? { ...target, rowTabs: terminalRowTabIds(state.spine, target.rowId) } : target,
  })
}

/** The ids of terminal row `rowId`'s tabs, open and closing, sorted. */
export function terminalRowTabIds(spine: Spine | null, rowId: string): string[] {
  return [
    ...(spine?.terminals ?? []).filter((t) => t.row?.id === rowId),
    ...rowClosingTerminals(closingTerminalsOf(spine), rowId),
  ]
    .map((t) => t.id)
    .sort()
}

export function closeForceStopClosing(): void {
  setState({ forceStopClosingTarget: null })
}

/** Force-stops a closing terminal, every closing tab of a terminal row, or a
 * closing tab, at once and with no grace; its close's status says how it ended. */
export function forceStopClosing(
  target: ForceStopClosingTarget,
  accepted: readonly string[] | null = null,
): Promise<ConfirmAnswer> {
  switch (target.kind) {
    case "terminal": {
      const closing = closingTerminalOf(state.spine, target.terminalId)
      if (closing === undefined) return Promise.resolve({ kind: "gone", message: null })
      const owner = ownerRefFromWire(closing.owner)
      return confirmedChange(
        terminalDeleteRequest(owner, target.terminalId, accepted, true).then(tellAccepted),
        "force-stop the terminal",
        { terminal: prose`${chip(closing.label)}` },
      )
    }
    case "row":
      return confirmedChange(
        terminalsApi.removeRow(target.rowId, accepted, true).then(tellAccepted),
        "force-stop the terminal",
        { "terminal-row": prose`The terminal` },
      )
    case "tab":
      return confirmedChange(
        tabsApi
          .remove(target.sessionId, target.tabId, accepted, true)
          .then((closed) => tellAccepted(closed.accepted)),
        "force-stop the tab",
        { tab: tabNamed(target.sessionId, target.tabId), session: agentNamed(target.sessionId) },
      )
    default:
      return assertNever(target)
  }
}

/** Returns the last shown tab in `terminalId`'s row if still live, else `terminalId`. */
export function terminalRowLanding(terminalId: string): string {
  const terminals = state.spine?.terminals ?? []
  const rowId = terminals.find((t) => t.id === terminalId)?.row?.id
  if (rowId === undefined) return terminalId
  const shown = lastShownRowTab.get(rowId)
  return shown !== undefined && terminals.some((t) => t.id === shown && t.row?.id === rowId)
    ? shown
    : terminalId
}

const lastShownRowTab = new Map<string, string>()

export function openDeleteTerminal(terminalId: string): void {
  setState({ deleteTerminalTarget: terminalId })
}

export function closeDeleteTerminal(): void {
  setState({ deleteTerminalTarget: null })
}

/** Resolves a terminal's owner from the current spine, or undefined if gone. */
export function findTerminalOwner(
  terminalId: string,
): TerminalOwnerRef | undefined {
  const terminal = state.spine?.terminals.find((t) => t.id === terminalId)
  return terminal ? ownerRefFromWire(terminal.owner) : undefined
}

function terminalDeleteRequest(
  owner: TerminalOwnerRef,
  terminalId: string,
  accepted: readonly string[] | null,
  forceStop = false,
): Promise<Accepted> {
  switch (owner.kind) {
    case "session":
      return terminalsApi.remove(owner.sessionId, terminalId, accepted, forceStop)
    case "project":
      return terminalsApi.removeForProject(owner.projectId, terminalId, accepted, forceStop)
    case "standalone":
      return terminalsApi.removeStandalone(terminalId, accepted, forceStop)
    default:
      return assertNever(owner)
  }
}

/** Closes a terminal via its owner's REST endpoint; selection clears on the next spine prune. */
export function deleteTerminal(
  terminalId: string,
  accepted: readonly string[] | null = null,
): Promise<ConfirmAnswer> {
  const owner = findTerminalOwner(terminalId)
  if (owner === undefined) return Promise.resolve({ kind: "gone", message: null })
  // A terminal whose owner is gone is gone with it.
  return closedHere(
    [terminalId],
    confirmedChange(terminalDeleteRequest(owner, terminalId, accepted).then(tellAccepted), "close the terminal", {
      terminal: terminalNamed(terminalId),
      ...(owner.kind === "session" ? { session: agentNamed(owner.sessionId) } : {}),
      ...(owner.kind === "project" ? { project: projectNamed(owner.projectId) } : {}),
    }),
  )
}

// --- Agent tabs ---

// Newly added tabs not yet seen in a workspace document, preventing a stale spine from pruning them.
const addedAgentTabsNotYetListed = new Set<string>()

function checkAddedAgentTabStillThere(sessionId: string, tabId: string): void {
  sessionsApi.liveTabs(sessionId).then(
    (live) => {
      if (!Array.isArray(live?.tabs) || live.tabs.some((t) => t.id === tabId)) return
      pruneAddedAgentTab(tabId)
    },
    (e: unknown) => {
      if (e instanceof SessionsApiError && e.reason === "unknown" && e.subject === "session") {
        pruneAddedAgentTab(tabId)
      }
    },
  )
}

function pruneAddedAgentTab(tabId: string): void {
  if (!addedAgentTabsNotYetListed.delete(tabId)) return
  const spine = state.spine
  const target = state.selectedTarget
  if (spine === null || target?.kind !== "agent" || target.tabId !== tabId) return
  pruneSelectionIfGone(
    spine,
    spine.sessions,
    spine.terminals,
    closingTerminalsOf(spine),
    state.pendingTerminalOrder,
  )
}

/** Adds an extra provider tab to a session and selects it immediately from the 201 reply. */
export function addTab(sessionId: string, provider?: string): void {
  if (state.createTabInFlight.includes(sessionId)) return
  setState({ createTabInFlight: [...state.createTabInFlight, sessionId] })
  const clearInFlight = () =>
    setState({
      createTabInFlight: state.createTabInFlight.filter((s) => s !== sessionId),
    })
  tabsApi
    .create(sessionId, provider)
    .then((created) => {
      clearInFlight()
      addedAgentTabsNotYetListed.add(created.tab_id)
      selectTab(sessionId, created.tab_id)
    })
    .catch((e) => {
      clearInFlight()
      notifyError(errorNotice(e, "Could not create the tab. Try again."))
    })
}

export function openCloseTab(sessionId: string, tabId: string): void {
  setState({ closeTabTarget: { sessionId, tabId } })
}

export function closeCloseTab(): void {
  setState({ closeTabTarget: null })
}

export function openStopTab(sessionId: string, tabId: string): void {
  setState({ stopTabTarget: { sessionId, tabId } })
}

export function closeStopTab(): void {
  setState({ stopTabTarget: null })
}

/** Stops a running tab's process without closing the tab; outcome rides the status stream. */
export function stopTab(
  sessionId: string,
  tabId: string,
  accepted: readonly string[] | null = null,
): Promise<ConfirmAnswer> {
  return confirmedChange(tabsApi.stop(sessionId, tabId, accepted).then(tellAccepted), "stop the tab", {
    tab: tabNamed(sessionId, tabId),
    session: agentNamed(sessionId),
  })
}

/** Opens the polite detach confirmation (graceful shutdown; agent remains listed as Detached). */
export function openStopAgent(sessionId: string): void {
  setState({ stopAgentTarget: sessionId })
}

export function closeStopAgent(): void {
  setState({ stopAgentTarget: null })
}

export function openRecreateWorkingCopy(sessionId: string): void {
  setState({ recreateWorkingCopyTarget: sessionId })
}

export function closeRecreateWorkingCopy(): void {
  setState({ recreateWorkingCopyTarget: null })
}

/** Opens the immediate force-stop confirmation (Task Manager; skips shutdown grace). */
export function openForceStopAgent(sessionId: string): void {
  setState({ forceStopAgentTarget: sessionId })
}

export function closeForceStopAgent(): void {
  setState({ forceStopAgentTarget: null })
}

/** Closes a tab after the server confirms, moving focus off it so subscribing does not relaunch it. */
export function closeTab(
  sessionId: string,
  tabId: string,
  accepted: readonly string[] | null = null,
): Promise<ConfirmAnswer> {
  // Capture the neighbour from the strip as shown before the DELETE changes it.
  const listed = state.spine?.sessions.find((s) => s.id === sessionId)
  const neighbour = tabAfterClose(
    listed
      ? sessionAsShown(
          listed,
          state.pendingTabOrder[sessionId],
          state.pendingSlotTab[sessionId],
        ).tabs
      : [],
    tabId,
  )
  const closing = tabsApi.remove(sessionId, tabId, accepted).then((closed) => {
      tellAccepted(closed.accepted)
      dropTabStarted(tabId)
      // Record slot promotion before reading `slotTabIdFor`, since the spine is still pre-close.
      if (closed.promoted !== null) {
        setState({
          pendingSlotTab: {
            ...state.pendingSlotTab,
            [sessionId]: {
              closedTabId: tabId,
              promotedTabId: closed.promoted,
            },
          },
        })
      }
      const target = state.selectedTarget
      const focused =
        target?.kind === "agent" &&
        target.sessionId === sessionId &&
        target.tabId === tabId
      if (!focused) {
        if (state.selectedSessionId === sessionId && shownStackTab(sessionId) === tabId) {
          const onTop = neighbour ?? slotTabIdFor(sessionId)
          writeStackMemory(sessionId, { tab: onTop })
          setState({ stackTabs: { ...state.stackTabs, [sessionId]: onTop } })
          fallBackTo(() => syncUrl("replace"))
        }
        return
      }
      // Select via `selectTab` (not `selectSession`) so a stale spine cannot re-focus the closed tab.
      const landing = neighbour ?? slotTabIdFor(sessionId)
      fallBackTo(() => selectTab(sessionId, landing, { urlMode: "replace" }))
    })
  return closedHere(
    [tabId],
    confirmedChange(closing, "close the tab", {
      tab: tabNamed(sessionId, tabId),
      session: agentNamed(sessionId),
    }),
  )
}

/** Optimistically reorders a session's tab strip (`orderedIds` must be a complete permutation). */
export function reorderTabs(sessionId: string, orderedIds: string[]): void {
  const entry: PendingTabOrder = { ids: orderedIds, answered: null }
  setState({ pendingTabOrder: { ...state.pendingTabOrder, [sessionId]: entry } })
  const drop = () => {
    if (state.pendingTabOrder[sessionId] !== entry) return
    const { [sessionId]: _dropped, ...rest } = state.pendingTabOrder
    setState({ pendingTabOrder: rest })
  }
  tabsApi.reorder(sessionId, orderedIds).then(
    (reordered) => {
      if (state.pendingTabOrder[sessionId] !== entry) return
      setState({
        pendingTabOrder: {
          ...state.pendingTabOrder,
          [sessionId]: {
            ids: orderedIds,
            answered: {
              seq: loadWorkspaceSeq,
              minRev: reordered?.min_workspace_rev ?? null,
            },
          },
        },
      })
    },
    (e) => {
      drop()
      notifyError(errorNotice(e, "Could not reorder the tabs."))
    },
  )
}

/** Changes a tab's provider for its next launch; resolves false (after toasting) on refusal. */
export async function retargetTab(
  sessionId: string,
  tabId: string,
  provider: string,
): Promise<boolean> {
  try {
    const accepted = await tabsApi.patch(sessionId, tabId, provider)
    tellAccepted(accepted)
    return true
  } catch (e) {
    tellingFailedRecord(e)
    notifyError(errorNotice(e, "Could not change the provider."))
    return false
  }
}

/** Pins a tab as the agent's first tab; reflected once the server pushes the updated spine. */
export function makeTabFirst(sessionId: string, tabId: string): void {
  tabsApi
    .makeFirst(sessionId, tabId)
    .then(tellAccepted, (e: unknown) => {
      tellingFailedRecord(e)
      notifyError(errorNotice(e, "Could not make the tab the first tab."))
    })
}

/** Starts a dormant tab from its card, latching it started only after the server accepts. */
export function startDormantTab(sessionId: string, tabId: string): Promise<void> {
  selectTab(sessionId, tabId)
  return tabsApi.start(sessionId, tabId).then(
    (accepted) => {
      tellAccepted(accepted)
      markTabStarted(tabId)
    },
    (e: unknown) => {
      tellingFailedRecord(e)
      notifyError(errorNotice(e, "Could not start the tab."))
    },
  )
}

/** Clears a stopped tab's conversation and starts a new one in it. */
export function startNewConversation(sessionId: string, tabId: string): Promise<void> {
  selectTab(sessionId, tabId)
  return tabsApi.newConversation(sessionId, tabId).then(
    (accepted) => {
      tellAccepted(accepted)
      markTabStarted(tabId)
    },
    (e: unknown) => {
      tellingFailedRecord(e)
      notifyError(errorNotice(e, "Could not start a new conversation."))
    },
  )
}

function markTabStarted(tabId: string): void {
  if (state.startedDormantTabs.includes(tabId)) return
  setState({ startedDormantTabs: [...state.startedDormantTabs, tabId] })
}

function dropTabStarted(tabId: string): void {
  if (!state.startedDormantTabs.includes(tabId)) return
  setState({
    startedDormantTabs: state.startedDormantTabs.filter((t) => t !== tabId),
  })
}

// The key dux reports a tab's launch under, `tab-launch-<tab id>`: a failure, but also a
// reconnect that worked or a start it refused. A failed launch removes a new tab, which
// its socket would otherwise read as a close.
const TAB_LAUNCH_KEY_PREFIX = "tab-launch-"
// Ids of tabs whose launch failed, kept so a socket that gives up afterwards stays quiet.
// Oldest dropped past the cap.
const FAILED_LAUNCHES_KEPT = 50
const failedTabLaunches = new Set<string>()

function isFailureTone(tone: string | undefined): boolean {
  return tone === "warning" || tone === "error"
}

function tabGoneToastId(tabId: string): string {
  return `tab-gone-${tabId}`
}

// The launch failure can arrive after the socket gave up, so it also takes back a
// notice already raised for the tab. dux publishes the workspace before the status that
// reports it, so a tab the workspace still lists was kept (a stopped tab whose restart
// failed) and can still be closed from another device; only a tab already gone is a
// brand-new one the failure removed.
function noteTabLaunchFailed(key: string): void {
  const tabId = key.slice(TAB_LAUNCH_KEY_PREFIX.length)
  const kept = state.spine?.sessions.some((s) => s.tabs.some((t) => t.id === tabId)) ?? false
  if (kept) return
  failedTabLaunches.add(tabId)
  for (const oldest of failedTabLaunches) {
    if (failedTabLaunches.size <= FAILED_LAUNCHES_KEPT) break
    failedTabLaunches.delete(oldest)
  }
  dismissNotification(tabGoneToastId(tabId))
}

// Names of tabs the workspace stopped listing while their agent stayed, kept so a
// socket that gives up afterwards can say which tab went. Oldest dropped past the cap.
const DEPARTED_TABS_KEPT = 50
const departedTabNames = new Map<string, string>()

function noteDepartedTabs(before: SessionView[], after: SessionView[]): void {
  for (const previous of before) {
    const now = after.find((s) => s.id === previous.id)
    if (now === undefined) continue
    for (const tab of previous.tabs) {
      if (now.tabs.some((t) => t.id === tab.id)) continue
      const label = tabProseLabel(previous.tabs, tab.id, previous.closing_tabs)
      if (label !== undefined) departedTabNames.set(tab.id, label)
    }
  }
  for (const oldest of departedTabNames.keys()) {
    if (departedTabNames.size <= DEPARTED_TABS_KEPT) break
    departedTabNames.delete(oldest)
  }
}

function tabClosedElsewhereNotice(sessionId: string, tabId: string): Prose {
  const label = departedTabNames.get(tabId)
  departedTabNames.delete(tabId)
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  const tab = label === undefined ? prose`A tab` : prose`The ${chip(label)} tab`
  const agent = session === undefined ? prose`its agent` : prose`the agent ${chip(sessionLabel(session))}`
  return prose`${tab} of ${agent} was closed from another browser, the terminal UI or the command line. Carry on in one of the agent's other tabs, or open a new one.`
}

/** Clears the dormant-start latch and notifies when a retrying PTY socket hits 404 (tab closed),
 *  unless the tab went because its launch failed, which dux reports on its own. */
export function handleTabGone(sessionId: string, tabId: string): void {
  dropTabStarted(tabId)
  if (failedTabLaunches.has(tabId)) return
  notifyError(tabClosedElsewhereNotice(sessionId, tabId), { id: tabGoneToastId(tabId) })
}

export function openDiscard(target: DiscardTarget): void {
  setState({ discardTarget: target })
}

export function closeDiscard(): void {
  setState({ discardTarget: null })
}

function discardWhat(row: ChangedFileView | undefined, plain: boolean): string {
  if (plain) return row !== undefined && isFolderRow(row) ? "delete the folder" : "delete the file"
  return row === undefined || row.kind === undefined ? "discard the changes" : "delete the folder"
}

function discardTargets(sessionId: string, path: string): GoneTargets {
  return {
    session: agentNamed(sessionId),
    file: prose`The file ${chip(path)}`,
    folder: prose`The folder ${chip(path)}`,
  }
}

function classifyDiscardFailure(
  sessionId: string,
  path: string,
  row: ChangedFileView | undefined,
  e: unknown,
  what: string,
  fallbackReason?: Notice,
): DiscardEntryOutcome {
  if (e === undefined) {
    return {
      kind: "refused",
      path,
      row,
      reason: fallbackReason ?? `Could not ${what}.`,
      retryable: false,
    }
  }
  tellingFailedRecord(e)
  if (e instanceof ReplyError && e.reason === "unknown" && e.subject === "session") {
    return {
      kind: "gone",
      target: "session",
      path,
      row,
      reason: goneSentence(agentNamed(sessionId)),
    }
  }
  if (e instanceof ReplyError && e.reason === "changed" && e.subject === "file") {
    return {
      kind: "gone",
      target: "file",
      path,
      row,
      reason: confirmSentence(e, what),
    }
  }
  if (
    e instanceof ReplyError &&
    e.reason === "unknown" &&
    (e.subject === "file" || e.subject === "folder")
  ) {
    const target = discardTargets(sessionId, path)[e.subject]!
    return {
      kind: "gone",
      target: e.subject,
      path,
      row,
      reason: goneSentence(target),
    }
  }
  if (mayHaveBeenMade(e)) {
    return {
      kind: "unknown",
      path,
      row,
      reason: confirmSentence(e, what),
    }
  }
  return {
    kind: "refused",
    path,
    row,
    reason: confirmSentence(e, what),
    retryable: e instanceof ReplyError && e.reason === "in-the-way" && e.retryAfter !== null,
  }
}

/** Classifies every file's discard answer and builds the shared report used by
 * both single-file and multi-file discards. */
export function reportDiscard(
  sessionId: string,
  params: {
    paths: readonly string[]
    rows: readonly ChangedFileView[]
    plainFolder: boolean
    done: readonly string[]
    deleted?: Readonly<Record<string, number>>
    failed: readonly DiscardManyFailure[]
    stopped?: DiscardManyStopped
  },
): DiscardReport {
  const { paths, rows, plainFolder, done, deleted, failed, stopped } = params
  const byPath = new Map(rows.map((row) => [row.path, row]))
  const fallbackRow = (path: string): ChangedFileView => ({
    path,
    status: plainFolder ? "?" : "M",
    additions: 0,
    deletions: 0,
    binary: false,
    diff_excluded: false,
  })

  const entries: DiscardEntryOutcome[] = []
  for (const path of done) {
    entries.push({
      kind: "discarded",
      path,
      row: byPath.get(path) ?? fallbackRow(path),
      ...(deleted?.[path] !== undefined ? { deleted: deleted[path] } : {}),
    })
  }
  for (const entry of failed) {
    const row = byPath.get(entry.path)
    const what = discardWhat(row, plainFolder)
    entries.push(
      classifyDiscardFailure(
        sessionId,
        entry.path,
        row,
        entry.error,
        what,
        entry.said ?? entry.message,
      ),
    )
  }
  if (stopped !== undefined) {
    const doneSet = new Set(done)
    const failedSet = new Set(failed.map((entry) => entry.path))
    const stoppedPaths =
      stopped.paths ?? paths.filter((path) => !doneSet.has(path) && !failedSet.has(path))
    // A stopped discard answers for the first path and never sends the rest.
    const [heldPath, ...notSentPaths] = stoppedPaths
    if (heldPath !== undefined) {
      const row = byPath.get(heldPath)
      entries.push(
        classifyDiscardFailure(
          sessionId,
          heldPath,
          row,
          stopped.error,
          discardWhat(row, plainFolder),
          stopped.said ?? stopped.message,
        ),
      )
    }
    if (notSentPaths.length > 0) {
      const what =
        notSentPaths.length === 1
          ? discardWhat(byPath.get(notSentPaths[0]!), plainFolder)
          : plainFolder
            ? "delete the files"
            : "discard the files"
      const reason =
        stopped.error !== undefined
          ? confirmSentence(stopped.error, what)
          : (stopped.said ?? stopped.message)
      for (const path of notSentPaths) {
        entries.push({
          kind: "unsent",
          path,
          row: byPath.get(path),
          reason,
        })
      }
    }
  }
  return discardReport(entries, { plainFolder })
}

/** Applies a discard report: raises its one notice when the confirmation closes,
 * or keeps the confirmation open with the same message and tone. */
export function applyDiscardReport(report: DiscardReport): ConfirmAnswer {
  if (report.sessionGone) {
    return { kind: "gone", message: report.message }
  }
  if (report.close) {
    if (report.message.length > 0) {
      if (report.tone === "success") notifySuccess(report.message)
      else if (report.tone === "warning") notifyWarning(report.message)
      else notifyError(report.message)
    }
    return { kind: "went" }
  }
  return {
    kind: "refused",
    message: report.message,
    notice: report.tone === "warning" ? "warning" : "error",
    ...(report.retryable ? { retryable: true } : {}),
  }
}

/** Discards working-tree changes for `row` (or deletes in a dux-created plain folder) and confirms with a toast. */
export function discardFile(sessionId: string, row: ChangedFileView): Promise<ConfirmAnswer> {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  const plain = session !== undefined && isPlainFolderChanges(session.workspace)
  const request: Promise<number | undefined> = plain
    ? git.discardPlain(sessionId, row.path).then(() => undefined)
    : git.discard(sessionId, row.path, discardConfirmation(row))
  return request.then(
    (went): ConfirmAnswer => {
      refreshExpandedParents(sessionId, "unstaged", [row.path])
      void reconcileChanges(sessionId)
      const report = reportDiscard(sessionId, {
        paths: [row.path],
        rows: [row],
        plainFolder: plain,
        done: [row.path],
        deleted: went === undefined ? undefined : { [row.path]: went },
        failed: [],
      })
      return applyDiscardReport(report)
    },
    (e: unknown): ConfirmAnswer => {
      if (!neverSent(e)) void reconcileChanges(sessionId)
      const report = reportDiscard(sessionId, {
        paths: [row.path],
        rows: [row],
        plainFolder: plain,
        done: [],
        failed: [
          {
            path: row.path,
            message: e instanceof Error ? e.message : "discard failed",
            error: e,
          },
        ],
      })
      return applyDiscardReport(report)
    },
  )
}

export function openCommit(sessionId: string): void {
  setState({ commitTarget: sessionId, commitDraft: state.commitDrafts[sessionId] ?? "" })
}

/** Closes the commit dialog while preserving the draft for this agent (and keeping text during close animation). */
export function closeCommit(): void {
  const target = state.commitTarget
  if (target === null) return
  const gone = state.spine !== null && !state.spine.sessions.some((s) => s.id === target)
  setState({
    commitTarget: null,
    commitDrafts: withCommitDraft(state.commitDrafts, target, gone ? "" : state.commitDraft),
  })
}

/** Clears the saved draft and closes Commit when a matching commit message lands. */
export function commitLanded(sessionId: string, message: string): void {
  const kept = state.commitDrafts[sessionId] === message
  const open = state.commitTarget === sessionId && state.commitDraft === message
  if (!kept && !open) return
  setState({
    ...(open ? { commitTarget: null } : {}),
    commitDrafts: kept ? withCommitDraft(state.commitDrafts, sessionId, "") : state.commitDrafts,
  })
}

function withCommitDraft(
  drafts: Record<string, string>,
  sessionId: string,
  message: string,
): Record<string, string> {
  const next = { ...drafts }
  if (message.trim() === "") delete next[sessionId]
  else next[sessionId] = message
  return next
}

export function setCommitDraft(text: string): void {
  setState({ commitDraft: text })
}

/** Opens the code editor for `root` (overlay on desktop, standalone route on mobile), keeping existing tabs. */
export function openEditor(
  root: EditorRoot,
  initialPath: string | null = null,
  mode: EditorViewMode = "file",
  opts?: { urlMode?: "replace" },
): void {
  const effectiveMode: EditorViewMode = editorMode(root, mode, initialPath)
  // Mobile renders no overlay; open the standalone editor route in this tab instead.
  if (isMobileViewport()) {
    openStandaloneEditorInThisTab(root, { mode: effectiveMode, path: initialPath })
    return
  }
  const editorPatch: Partial<DuxState> & { theater: boolean } = {
    editorTarget: { root, initialPath, initialMode: effectiveMode },
    editorRoute: { root, mode: effectiveMode, path: initialPath },
    ...theaterSuspendPatch(),
  }
  if (initialPath !== null)
    editorOpenFile(root, initialPath, { mode: effectiveMode })
  // Commit target selection and editor open in one patch so history gets a single entry.
  if (root.kind === "terminal") {
    const selected = state.selectedTarget
    if (
      selected === null ||
      selected.kind !== "terminal" ||
      selected.terminalId !== root.terminalId
    ) {
      selectTerminal(root.terminalId, root.owner, {
        urlMode: opts?.urlMode,
        extra: editorPatch,
      })
      return
    }
    setState(withTheaterLayout(editorPatch))
    syncUrl(opts?.urlMode)
    return
  }
  if (state.selectedSessionId !== root.sessionId) {
    selectSessionRoute(root.sessionId, opts?.urlMode, undefined, editorPatch)
    return
  }
  setState(withTheaterLayout(editorPatch))
  syncUrl(opts?.urlMode)
}

export function closeEditor(opts?: { urlMode?: "replace" }): void {
  if (state.editorTarget === null && state.editorRoute === null) return
  setState(
    withTheaterLayout({
      editorTarget: null,
      editorRoute: null,
      standaloneEditor: false,
      ...theaterResumePatch(),
    }),
  )
  syncUrl(opts?.urlMode)
}

/** Syncs `editorRoute` and URL when `EditorBody` switches active tab or mode (ignores stale/unchanged reports). */
export function editorSyncActiveTab(
  root: EditorRoot,
  mode: EditorViewMode,
  path: string | null,
  view: EditorViewState | undefined,
): void {
  const cur = state.editorRoute
  if (cur === null || !sameRoot(cur.root, root)) return
  if (cur.mode === mode && cur.path === path) return
  const settled =
    view === undefined ? undefined : { ...view, line: null, top: null }
  setState({
    editorRoute: { root, mode, path, view: canonicalEditorView(mode, path, settled) },
  })
  // A phone shows the tree or a file, so leaving the tree for a file is a move
  // Back undoes; a switch between files stays one entry.
  const leavesTree = isMobileViewport() && cur.path === null && path !== null
  syncUrl(leavesTree ? "push" : undefined)
}

/** Replaces the active file's view query parameters (preview, language, encoding) in the URL. */
export function editorSyncView(
  root: EditorRoot,
  path: string,
  patch: Partial<Pick<EditorViewState, "preview" | "language" | "encoding">>,
): void {
  const cur = state.editorRoute
  if (cur === null || !sameRoot(cur.root, root) || cur.path !== path) return
  const next = canonicalEditorView(cur.mode, path, {
    ...(cur.view ?? DEFAULT_EDITOR_VIEW),
    ...patch,
  })
  if (sameEditorView(next, cur.view)) return
  setState({ editorRoute: { ...cur, view: next } })
  syncUrl()
}

/** Clears one-shot arrival coordinates (`line`, `top`) from the route once handled. */
export function editorConsumeArrival(root: EditorRoot, path: string): void {
  const cur = state.editorRoute
  if (cur === null || !sameRoot(cur.root, root) || cur.path !== path) return
  if (cur.view === undefined || (cur.view.line === null && cur.view.top === null)) return
  setState({
    editorRoute: {
      ...cur,
      view: canonicalEditorView(cur.mode, path, { ...cur.view, line: null, top: null }),
    },
  })
  syncUrl()
}

// --- Editor tabs ---

export function editorTabsFor(root: EditorRoot): EditorTabsState {
  return state.editorTabs[rootKey(root)] ?? emptyTabsState()
}

// Skips `setState` on reference-equal reducer output to avoid fanning out global re-renders on no-ops.
function setEditorTabsFor(
  root: EditorRoot,
  next: EditorTabsState,
  also: Partial<DuxState> = {},
): void {
  const key = rootKey(root)
  if (state.editorTabs[key] === next) return
  setState({ ...also, editorTabs: { ...state.editorTabs, [key]: next } })
  pruneRootDrafts(key, new Set(next.tabs.map((t) => t.id)))
  syncBeforeUnloadGuard(hasAnyDirtyTab(state.editorTabs))
}

/** Opens, activates, or preview-replaces a file tab; omitting `opts.mode` preserves an open tab's mode. */
export function editorOpenFile(
  root: EditorRoot,
  path: string,
  opts: { mode?: EditorViewMode; pin?: boolean } = {},
): void {
  // Keep `undefined` untouched so plain activation preserves an existing diff view.
  const mode =
    opts.mode !== undefined ? editorMode(root, opts.mode, path) : undefined
  const prev = editorTabsFor(root)
  const next = editorOpenFilePure(prev, path, {
    mode,
    pin: opts.pin,
    newId: () => newClientId(),
  })
  const wasInFront = prev.tabs.find((t) => t.id === prev.activeId)
  const opened = wasInFront?.id !== next.activeId || wasInFront?.path !== path
  setEditorTabsFor(
    root,
    next,
    opened ? { editorFileOpens: state.editorFileOpens + 1 } : {},
  )
}

// Coerces to "file" when the root has no diff pipeline or the path opens in a viewer
// (a picture, a video or a song) rather than as text.
function editorMode(
  root: EditorRoot,
  mode: EditorViewMode,
  path: string | null,
): EditorViewMode {
  if (!rootHasDiff(root)) return "file"
  return path !== null && opensInViewer(path) ? "file" : mode
}

export function editorActivateTab(root: EditorRoot, tabId: string): void {
  const prev = editorTabsFor(root)
  const next = editorActivateTabPure(prev, tabId)
  setEditorTabsFor(
    root,
    next,
    next.activeId !== prev.activeId
      ? { editorFileOpens: state.editorFileOpens + 1 }
      : {},
  )
}

export function editorPinTab(root: EditorRoot, tabId: string): void {
  setEditorTabsFor(root, editorPinTabPure(editorTabsFor(root), tabId))
}

export function editorSetTabDirty(
  root: EditorRoot,
  tabId: string,
  dirty: boolean,
): void {
  setEditorTabsFor(root, editorSetTabDirtyPure(editorTabsFor(root), tabId, dirty))
}

export function editorSetTabMode(
  root: EditorRoot,
  tabId: string,
  mode: EditorViewMode,
): void {
  setEditorTabsFor(root, editorSetTabModePure(editorTabsFor(root), tabId, mode))
}

export function editorCloseTab(root: EditorRoot, tabId: string): void {
  setEditorTabsFor(root, editorCloseTabPure(editorTabsFor(root), tabId))
}

/** Retargets open tabs and the active `editorRoute` (preserving view state) across a file or folder rename. */
export function editorRenameTabPaths(
  root: EditorRoot,
  from: string,
  to: string,
): void {
  const cur = state.editorRoute
  const moved =
    cur !== null && cur.path !== null && sameRoot(cur.root, root)
      ? renamedUnder(cur.path, from, to)
      : null
  if (cur !== null && moved !== null) {
    setState({
      editorRoute: { ...cur, path: moved, view: canonicalEditorView(cur.mode, moved, cur.view) },
    })
  }
  setEditorTabsFor(root, editorRenameTabPathsPure(editorTabsFor(root), from, to))
  if (moved !== null) syncUrl()
}

function renamedUnder(path: string, from: string, to: string): string | null {
  if (path === from) return to
  return path.startsWith(`${from}/`) ? to + path.slice(from.length) : null
}

export function editorCloseTabsUnderPath(root: EditorRoot, path: string): void {
  setEditorTabsFor(root, editorCloseTabsUnderPathPure(editorTabsFor(root), path))
}

export function editorClearRoot(root: EditorRoot): void {
  clearEditorTabsForKey(rootKey(root))
}

function clearEditorTabsForKey(key: string): void {
  clearRootDrafts(key)
  if (!(key in state.editorTabs)) return
  const next = { ...state.editorTabs }
  delete next[key]
  setState({ editorTabs: next })
  syncBeforeUnloadGuard(hasAnyDirtyTab(state.editorTabs))
}

export function openEditorCloseTab(root: EditorRoot, tabId: string): void {
  setState({ editorCloseTabTarget: { root, tabId } })
}

export function closeEditorCloseTab(): void {
  setState({ editorCloseTabTarget: null })
}

export function openDelete(sessionId: string): void {
  setState({ deleteTarget: sessionId })
}

export function closeDelete(): void {
  setState({ deleteTarget: null })
}

/** Deletes an agent session; `branches` and `deleteFolder` are null when omitted by the dialog. */
export function deleteSession(
  sessionId: string,
  deleteWorktree: boolean,
  branches: DeleteBranchAnswers | null = null,
  accepted: readonly string[] | null = null,
  deleteFolder: boolean | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(
    sessionsApi.remove(sessionId, deleteWorktree, branches, accepted, deleteFolder),
    (e) => notifyError(errorNotice(e, "Could not delete the session.")),
  )
}

export function openRename(sessionId: string): void {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  setState({
    renameTarget: sessionId,
    renameDraft: session?.title ?? "",
    renameBranch: false,
  })
}

export function closeRename(): void {
  setState({ renameTarget: null, renameDraft: "", renameBranch: false })
}

// Treats an absent session as branch-named (the stricter validation rule).
function renameTargetBranchNamed(): boolean {
  const session = state.spine?.sessions.find((s) => s.id === state.renameTarget)
  return session ? supportsBranchRename(session.workspace) : true
}

export function setRenameDraft(raw: string): void {
  setState({ renameDraft: sanitizeAgentName(raw) })
}

export function setRenameBranch(renameBranch: boolean): void {
  setState({ renameBranch })
}

/** Renames an agent (empty title clears custom name); resolves false after toasting on refusal. */
export async function renameSession(
  sessionId: string,
  title: string,
  renameBranch = false,
): Promise<boolean> {
  try {
    const { accepted } = await sessionsApi.patch(sessionId, {
      title,
      rename_branch: renameBranch,
    })
    tellAccepted(accepted)
    return true
  } catch (e) {
    tellingFailedRecord(e)
    notifyError(errorNotice(e, "Could not rename the session."))
    return false
  }
}

/** Submits the rename dialog, closing it only on success so the user keeps their draft on failure. */
export async function submitRename(): Promise<void> {
  const id = state.renameTarget
  if (!id || state.renamePending) return
  const branchNamed = renameTargetBranchNamed()
  if (renameBlockedReason(state.renameDraft, state.renameBranch, branchNamed)) return
  const body = renamePayload(state.renameDraft, state.renameBranch, branchNamed)
  setState({ renamePending: true })
  try {
    if (await renameSession(id, body.title, body.rename_branch)) closeRename()
  } finally {
    setState({ renamePending: false })
  }
}

/** Opens the attach-PR dialog in place of the Pull requests dialog (restored on close). */
export function openAttachPullRequest(sessionId: string): void {
  setState({
    attachPullRequestTarget: sessionId,
    attachPullRequestDraft: "",
    pullRequestsTarget: null,
  })
}

export function closeAttachPullRequest(): void {
  setState({
    attachPullRequestTarget: null,
    attachPullRequestDraft: "",
    pullRequestsTarget: state.attachPullRequestTarget,
  })
}

export function setAttachPullRequestDraft(raw: string): void {
  setState({ attachPullRequestDraft: raw })
}

/** Asks dux to attach `pr` to the agent, giving it the app's wait for a new
 * agent; the lookup runs on and its end rides the status stream, which also
 * tells an attach dux took after the wait. */
export function attachPullRequest(sessionId: string, pr: string): Promise<ConfirmAnswer> {
  const agent = agentNamed(sessionId)
  const attaching = prose`the pull request ${chip(pr)} to ${lowerFirst(agent)}`
  return outwaited(
    (waited) =>
      sessionsApi.attachPullRequest(sessionId, pr).then(
        (taken): ConfirmAnswer => {
          if (taken.kind === "unrecorded") waited.unrecorded(taken.said)
          return { kind: "went" }
        },
        (e: unknown): ConfirmAnswer => refusedChange(e, "attach the pull request", { session: agent }),
      ),
    (seconds) =>
      prose`The server has not answered the request to attach ${attaching} after ${seconds} seconds. It may already be attached, so look at the agent's pull requests before attaching it again.`,
  )
}

/** A name built to open a sentence ("The agent `x`"), set inside one. */
function lowerFirst(named: Prose): Prose {
  const [first, ...rest] = named
  if (typeof first !== "string") return named
  return [first.charAt(0).toLowerCase() + first.slice(1), ...rest]
}

export function openPullRequests(sessionId: string): void {
  setState({ pullRequestsTarget: sessionId })
}

export function closePullRequests(): void {
  setState({ pullRequestsTarget: null })
}

function toastPullRequestRefusal(fallback: string): (e: unknown) => void {
  return (e) => notifyError(errorNotice(e, fallback))
}

export function toggleHideFinishedPullRequests(): void {
  configApi.toggleHideFinishedPullRequests().then(tellUnrecorded, (e: unknown) => {
    tellingFailedRecord(e)
    notifyError(errorText(e, "Could not change whether finished pull requests are hidden."))
  })
}

export function refreshPullRequests(sessionId: string): void {
  sessionsApi
    .refreshPullRequests(sessionId)
    .then(
      tellPullRequestChange,
      toastPullRequestRefusal("Could not refresh the pull request information."),
    )
}

export function hidePullRequest(sessionId: string, pr: PrKeyView): void {
  sessionsApi
    .hidePullRequest(sessionId, pr)
    .then(tellPullRequestChange, toastPullRequestRefusal("Could not hide the pull request."))
}

export function showPullRequest(sessionId: string, pr: PrKeyView): Promise<void> {
  return sessionsApi
    .showPullRequest(sessionId, pr)
    .then(
      tellPullRequestChange,
      toastPullRequestRefusal("Could not show the pull request again."),
    )
}

export function setPullRequestSort(
  sessionId: string,
  mode: "automatic" | "manual",
): void {
  sessionsApi
    .setPullRequestSort(sessionId, mode)
    .then(
      tellPullRequestChange,
      toastPullRequestRefusal("Could not change how the pull requests are sorted."),
    )
}

export function movePullRequest(
  sessionId: string,
  pr: PrKeyView,
  to: "top" | "up" | "down",
): void {
  sessionsApi
    .movePullRequest(sessionId, pr, to)
    .then(tellPullRequestChange, toastPullRequestRefusal("Could not move the pull request."))
}

/** Persists a pull-request drag order; resolves false after toasting so the UI
 * can show the list dux has, and true when dux made it, saved or not. */
export function reorderPullRequests(
  sessionId: string,
  order: PrKeyView[],
): Promise<boolean> {
  return sessionsApi.reorderPullRequests(sessionId, order).then(
    (change) => {
      tellPullRequestChange(change)
      return true
    },
    (e: unknown) => {
      toastPullRequestRefusal("Could not reorder the pull requests.")(e)
      return false
    },
  )
}

export function detachPullRequest(sessionId: string, pr: PrKeyView): void {
  sessionsApi
    .detachPullRequest(sessionId, pr)
    .then(tellPullRequestChange, toastPullRequestRefusal("Could not detach the pull request."))
}

export function openChangeProvider(sessionId: string): void {
  setState({ changeProviderTarget: sessionId })
}

export function closeChangeProvider(): void {
  setState({ changeProviderTarget: null })
}

/** Swaps a session's provider for its next launch. dux answers a provider it
 * does not configure itself, and its sentence stays inside the dialog. */
export function changeAgentProvider(sessionId: string, provider: string): Promise<ConfirmAnswer> {
  const request = sessionsApi
    .patch(sessionId, { provider })
    .then(({ accepted }) => tellAccepted(accepted))
  return confirmedChange(request, "change the provider", {
    session: agentNamed(sessionId),
  })
}

export function toggleSessionAutoReopen(
  sessionId: string,
  enabled: boolean,
): void {
  sessionsApi
    .patch(sessionId, { auto_reopen: enabled })
    .then(
      ({ accepted }) => tellAccepted(accepted),
      (e) =>
        notifyError(
          errorNotice(e, "Could not update auto-reopen."),
        ),
    )
}

/** Relaunches an agent (`force` starts fresh without resume) and bumps `terminalEpoch` on success. */
export function reconnectSession(
  sessionId: string,
  force: boolean,
  accepted: readonly string[] | null = null,
): Promise<ConfirmAnswer> {
  const answer = confirmedChange(
    sessionsApi.reconnect(sessionId, force, accepted).then(tellAccepted),
    force ? "recreate the agent's session" : "reconnect the agent",
    { session: agentNamed(sessionId) },
  ).then((answered) => {
    if (answered.kind === "went") setState({ terminalEpoch: state.terminalEpoch + 1 })
    return answered
  })
  const reconnectTarget = {
    kind: "agent" as const,
    sessionId,
    tabId: slotTabIdFor(sessionId),
  }
  setState(
    withTheaterLayout({
      selectedTarget: reconnectTarget,
      selectedSessionId: sessionId,
      ...theaterPatch(reconnectTarget),
    }),
  )
  syncUrl()
  return answer
}

export function openGlobalEnv(): void {
  setState({
    globalEnvOpen: true,
    globalEnvVersion: state.bootstrap?.global_env_version ?? null,
    globalEnvConflict: null,
    globalEnvSession: state.globalEnvSession + 1,
    globalEnvSaving: false,
    globalEnvRefusal: null,
  })
}

export function closeGlobalEnv(): void {
  setState({
    globalEnvOpen: false,
    globalEnvConflict: null,
    globalEnvSaving: false,
    globalEnvRefusal: null,
  })
}

// The keys of the writes whose failure this page told the person itself: dux's
// status for the same write is not shown again.
const toldHere = new Set<string>()
const REMEMBERED_KEY_LIMIT = 20

/** Adds `key` to `keys`; a full set first forgets its oldest key. */
function rememberKey(keys: Set<string>, key: string): void {
  if (!keys.has(key) && keys.size >= REMEMBERED_KEY_LIMIT) {
    keys.delete(keys.values().next().value as string)
  }
  keys.add(key)
}

/** Takes away dux's status for a write whose record `operation` names, and
 * keeps its end from showing, since the caller tells what became of it. */
function tellingOperation(operation: string): void {
  rememberKey(toldHere, operation)
  dismissNotification(operation)
}

/** Takes away dux's status for a write whose already failed record `e` names,
 * and keeps its end from showing, since the caller tells that refusal. */
function tellingFailedRecord(e: unknown): void {
  if (!(e instanceof RecordFailedError)) return
  tellingOperation(e.operation)
}

/** Shows dux's sentence for a change it took but has no record of, which
 * nothing else will tell. */
function tellUnrecorded(taken: Taken): void {
  if (taken.kind === "unrecorded") notifyInfo(taken.said)
}

/** As `tellUnrecorded`, for a create, an add, a clone or an attach, under
 * `id` when it replaces a notice; the app's own sentence stands in for an
 * empty one of dux's. */
function tellUnrecordedSaid(said: string, id?: string): void {
  const words =
    said.trim() === ""
      ? "dux took the request but keeps no record of it, so it cannot say how it ends. Look in the list to see what it did."
      : said
  if (id === undefined) notifyInfo(words)
  else notifyInfo(words, { id })
}

/** Shows dux's sentence for an action on an agent, a tab, a terminal or a
 * branch that dux took but has no record of; any other end dux tells itself. */
function tellAccepted(accepted: Accepted): void {
  if (accepted.kind === "unrecorded") tellUnrecordedSaid(accepted.said)
}

/** Shows dux's sentence for a change to an agent's pull requests that dux
 * made and could not save; it stays as the person left it. */
function tellPullRequestChange(change: PullRequestChange): void {
  if (change.kind === "unsaved") notifyWarning(change.said)
}

/** Reloads config.toml. dux tells how a reload it took ends in its own
 * status, from the record it answers with while the reload is still waiting;
 * a refusal is a notice here. */
export function reloadConfig(): void {
  configApi.reload().then(tellUnrecorded, (e: unknown) => {
    notifyError(errorNotice(e, "Could not reload the config."))
  })
}

// Dialog-specific wording because the dialog retains the user's edits (unlike the server's generic error).
const GLOBAL_ENV_SAVE_REFUSED =
  "The global environment changed after this dialog read it, so nothing was saved. Reload the environment shows it as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

const GLOBAL_ENV_LEFT_REFUSED =
  "The global environment changed after its dialog read it, so your edits were not saved. Open Global environment to edit it as it is now."

/** Persists global env, one save at a time, while the dialog waits open: dux's
 * answer closes it, or keeps it with the conflict or the reason. The refusal
 * of a save whose dialog was closed or opened again meanwhile is a notice;
 * that it saved, dux tells this browser itself. */
export function saveGlobalEnv(env: Record<string, string>): void {
  if (state.globalEnvSaving) return
  const version = state.globalEnvVersion
  const session = state.globalEnvSession
  const waiting = () => state.globalEnvOpen && state.globalEnvSession === session
  setState({ globalEnvSaving: true, globalEnvConflict: null, globalEnvRefusal: null })
  configApi.persistGlobalEnv(env, version ?? undefined).then(
    (taken) => {
      if (waiting()) closeGlobalEnv()
      tellUnrecorded(taken)
    },
    (e) => {
      tellingFailedRecord(e)
      const stale = e instanceof SetChangedError
      const said = errorNotice(e, "Could not save the global environment.")
      if (!waiting()) {
        if (stale) notifyWarning(GLOBAL_ENV_LEFT_REFUSED)
        else notifyError(said)
        return
      }
      setState(
        stale
          ? { globalEnvSaving: false, globalEnvConflict: GLOBAL_ENV_SAVE_REFUSED }
          : { globalEnvSaving: false, globalEnvRefusal: said },
      )
    },
  )
}

/** Discards refused edits and reseeds the global env dialog from the server's current bootstrap. */
export function reloadGlobalEnvDraft(): Promise<void> {
  return refetchBootstrap()
    .then((b) =>
      setState({
        globalEnvVersion: b.global_env_version ?? null,
        globalEnvConflict: null,
        globalEnvEpoch: state.globalEnvEpoch + 1,
      }),
    )
    .catch(() =>
      notifyError("Could not reload the global environment. Try again in a moment."),
    )
}

/** Dismisses the conflict notice while keeping the current edits in the dialog. */
export function dismissGlobalEnvConflict(): void {
  setState({ globalEnvConflict: null })
}

export function openProjectSettings(projectId: string): void {
  setState({ projectSettingsTarget: projectId })
}

export function closeProjectSettings(): void {
  setState({ projectSettingsTarget: null })
}

/** Opens the project startup-command editor resolved from `sessionId`. */
export function openAgentStartupCommand(sessionId: string): void {
  setState({ agentStartupCommandTarget: sessionId })
}

export function closeAgentStartupCommand(): void {
  setState({ agentStartupCommandTarget: null })
}

/** Opens the project environment editor resolved from `sessionId`. */
export function openAgentEnv(sessionId: string): void {
  setState({ agentEnvTarget: sessionId })
}

export function closeAgentEnv(): void {
  setState({ agentEnvTarget: null })
}

// Session and project ids share no namespace, so check both scope and target.
function startupLogsStillTargets(
  scope: StartupLogsScope,
  id: string,
): boolean {
  return state.startupLogsScope === scope && state.startupLogsTarget === id
}

function startupLogsClient(scope: StartupLogsScope) {
  return scope === "project" ? projectsApi : sessionsApi
}

function readErrorKind(e: unknown, missingSubject: string): ReadErrorKind {
  if (e instanceof ReplyError) {
    if (e.reason === "unknown" && e.subject === missingSubject) return "missing"
    if (e.kind === "no-answer" || e.reason === "unavailable") return "retryable"
    return "failed"
  }
  return "retryable"
}

function loadStartupLogs(scope: StartupLogsScope, id: string): void {
  setState({
    startupLogsScope: scope,
    startupLogsTarget: id,
    startupLogsEntries: [],
    startupLogsSelected: null,
    startupLogsError: null,
    startupLogsErrorKind: null,
    startupLogsFailedName: null,
    startupLogsLoading: true,
  })
  startupLogsClient(scope)
    .startupLogs(id)
    .then((res) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({
        startupLogsEntries: res.entries,
        startupLogsSelected: res.selected,
        startupLogsError: null,
        startupLogsErrorKind: null,
        startupLogsFailedName: null,
        startupLogsLoading: false,
      })
    })
    .catch((e) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({
        startupLogsLoading: false,
        startupLogsError: errorNotice(e, "Could not load the startup command logs."),
        startupLogsErrorKind: readErrorKind(e, "startup-log"),
        startupLogsFailedName: null,
      })
    })
}

export function openStartupLogs(sessionId: string): void {
  loadStartupLogs("agent", sessionId)
}

export function openProjectStartupLogs(projectId: string): void {
  loadStartupLogs("project", projectId)
}

export function refreshStartupLogs(): void {
  const id = state.startupLogsTarget
  if (!id) return
  loadStartupLogs(state.startupLogsScope, id)
}

export function retryStartupLogs(): void {
  const id = state.startupLogsTarget
  if (!id) return
  if (state.startupLogsFailedName !== null) {
    selectStartupLog(state.startupLogsFailedName)
    return
  }
  loadStartupLogs(state.startupLogsScope, id)
}

export function selectStartupLog(name: string): void {
  const id = state.startupLogsTarget
  if (!id) return
  const scope = state.startupLogsScope
  setState({
    startupLogsLoading: true,
    startupLogsError: null,
    startupLogsErrorKind: null,
    startupLogsFailedName: null,
  })
  startupLogsClient(scope)
    .startupLogContent(id, name)
    .then((res) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({
        startupLogsSelected: res,
        startupLogsLoading: false,
        startupLogsError: null,
        startupLogsErrorKind: null,
        startupLogsFailedName: null,
      })
    })
    .catch((e) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({
        startupLogsLoading: false,
        startupLogsError: errorNotice(e, "Could not read the startup command log."),
        startupLogsErrorKind: readErrorKind(e, "startup-log"),
        startupLogsFailedName: name,
      })
    })
}

export function closeStartupLogs(): void {
  setState({
    startupLogsScope: "agent",
    startupLogsTarget: null,
    startupLogsEntries: [],
    startupLogsSelected: null,
    startupLogsLoading: false,
    startupLogsError: null,
    startupLogsErrorKind: null,
    startupLogsFailedName: null,
  })
}

export function rerunStartupCommand(sessionId: string): void {
  sessionsApi
    .rerunStartupCommand(sessionId)
    .then(tellAccepted, (e: unknown) => {
      tellingFailedRecord(e)
      notifyError(errorNotice(e, "Could not rerun the startup command."))
    })
}

export function openProjectInfo(projectId: string): void {
  setState({ projectInfoTarget: projectId })
}

export function closeProjectInfo(): void {
  setState({ projectInfoTarget: null })
}

export function openAgentInfo(sessionId: string): void {
  setState({ agentInfoTarget: sessionId })
}

export function closeAgentInfo(): void {
  setState({ agentInfoTarget: null })
}

export function openHeldBackVariables(sessionId: string): void {
  setState({ heldBackTarget: sessionId })
}

export function closeHeldBackVariables(): void {
  setState({ heldBackTarget: null })
}

export function openForceReconnect(sessionId: string): void {
  setState({ forceReconnectTarget: sessionId })
}

export function closeForceReconnect(): void {
  setState({ forceReconnectTarget: null })
}

function browsingOpen(): boolean {
  return state.addProjectOpen || state.standaloneAgentPickerOpen
}

// Sequence counter shared by both folder pickers so stale browse replies are dropped.
let browseSeq = 0

// Browses `path` (null = server's default start directory); resolves with the landed path or null if superseded/closed.
function runBrowse(path: string | null): Promise<string | null> {
  const seq = ++browseSeq
  const current = () => seq === browseSeq && browsingOpen()
  return browseApi
    .browse(path)
    .then((res) => {
      if (!current()) return null
      setState({
        browsePath: res.path,
        browseEntries: res.entries,
        browseLoading: false,
      })
      return res.path
    })
    .catch((e) => {
      if (!current()) return null
      setState({ browseEntries: [], browseLoading: false })
      notifyError(errorNotice(e, "Could not browse the directory."))
      return null
    })
}

let shortcutsSeq = 0

/** Opens the standalone-agent folder picker (skips git inspection, unlike add-project). */
export function openStandaloneAgentPicker(): void {
  if (isWorkspaceUnreachable(state)) return
  setState({
    standaloneAgentPickerOpen: true,
    standaloneProjectShortcuts: null,
    browseLoading: true,
    browseEntries: [],
  })
  void runBrowse(null)
  const seq = ++shortcutsSeq
  const current = () =>
    seq === shortcutsSeq && state.standaloneAgentPickerOpen
  browseApi
    .standaloneProjectShortcuts()
    .then((list) => {
      if (!current()) return
      setState({ standaloneProjectShortcuts: list })
    })
    .catch((e) => {
      if (!current()) return
      // Empty list (not null, which holds loading space) so the explorer remains usable.
      setState({ standaloneProjectShortcuts: { caption: "", rows: [] } })
      const said = errorNotice(e, "the server did not say why")
      notifyError(
        prose`Could not list your projects as shortcuts: ${endProse(typeof said === "string" ? [said] : said)}`,
      )
    })
}

export function closeStandaloneAgentPicker(): void {
  setState({ standaloneAgentPickerOpen: false })
}

/** Creates a standalone agent in `folder` and arms create-focus for it. */
export function createStandaloneAgent(
  folder: string,
  name: string,
  provider?: string,
): Promise<ConfirmAnswer> {
  armCreateFocus({ kind: "standalone" })
  return createdChange(
    () => sessionsApi.create({ kind: "standalone", folder, name, provider }),
    agentMaking(name),
    "create the standalone agent",
    {},
  )
}

/** Creates a standalone agent in a new server-created folder named after the agent. */
export function createStandaloneAgentInNewFolder(
  name: string,
  provider?: string,
): Promise<ConfirmAnswer> {
  armCreateFocus({ kind: "standalone" })
  return createdChange(
    () => sessionsApi.create({ kind: "standalone_new_folder", name, provider }),
    agentMaking(name),
    "create the standalone agent",
    {},
  )
}

export function openAddProject(): void {
  if (isWorkspaceUnreachable(state)) return
  setState({
    addProjectOpen: true,
    addProjectIntent: "add",
    browseLoading: true,
    browseEntries: [],
  })
  // Null opens at the server's configured `defaults.start_directory`.
  void runBrowse(null)
}

export function openAddProjectForInit(): void {
  if (isWorkspaceUnreachable(state)) return
  setState({
    addProjectOpen: true,
    addProjectIntent: "init",
    browseLoading: true,
    browseEntries: [],
  })
  void runBrowse(null)
}

export function closeAddProject(): void {
  setState({
    addProjectOpen: false,
    addProjectIntent: "add",
    projectPathInspection: null,
  })
}

function defaultCloneDestination(url: string, startFolder: string | null): string {
  const name = cloneDirName(url, state.bootstrap?.github_hosts ?? GITHUB_COM_ONLY)
  if (startFolder === null || name === null) return ""
  return `${startFolder.replace(/\/+$/, "")}/${name}`
}

// Monotonic sequence counters for dropping stale clone-dialog replies.
let cloneOpenSeq = 0
let cloneNameRequestSeq = 0
let cloneSubmitSeq = 0
let cloneCheckSeq = 0
// Active pre-submit folder check; editing the form cancels it until the actual clone POST fires.
let submitCheckSeq: number | null = null

function cancelSubmitCheck(): Partial<CloneProjectForm> {
  if (submitCheckSeq === null) return {}
  cloneCheckSeq++
  submitCheckSeq = null
  return { submitting: false }
}

interface PrCloneSnapshot {
  reference: string
  repository: string
  incompleteSummary: string | null
  hasProjects: boolean
  offer: PullRequestCloneOffer
  folder: "free" | "checkout"
  path: string
  name: string
}

// In-flight PR clones started by this tab, registered pre-request so async review-copy prompts match.
const pendingPrClones = new Map<number, { snapshot: PrCloneSnapshot; opId: string | null; at: number }>()
let pendingPrCloneSeq = 0
const PENDING_PR_CLONE_MS = 2 * 60 * 60 * 1000

// Updates the clone form and refreshes auto-derived destination; user edits clear `error`, background replies keep it.
function patchCloneProject(patch: Partial<CloneProjectForm>, byUser: boolean): void {
  const form = state.cloneProject
  if (!form) return
  const next = { ...form, ...patch }
  if (byUser) next.error = null
  if (!next.pathEdited) {
    next.path = defaultCloneDestination(next.url, next.startFolder)
  }
  setState({ cloneProject: next })
}

function cloneFormFor(openId: number): CloneProjectForm | null {
  const form = state.cloneProject
  return form?.openId === openId ? form : null
}

/** Initial state handed to the clone dialog when offering to clone a PR's repository. */
export interface ClonePullRequestInit {
  reference: string
  repository: string
  incompleteSummary: string | null
  hasProjects: boolean
  name: string
  offer: PullRequestCloneOffer
  /** Populated when reopening a PR clone that was refused pending review-copy confirmation. */
  reopened?: {
    path: string
    folder: "free" | "checkout"
    asked: ReviewCopyOutlook
  }
}

export function openCloneProject(pull?: ClonePullRequestInit): void {
  if (isWorkspaceUnreachable(state)) return
  // PR agents name their worktree after the PR head branch rather than a random pet name.
  const randomize = pull ? false : (state.bootstrap?.randomize_agent_names_by_default ?? false)
  const openId = ++cloneOpenSeq
  cloneCheckSeq++
  submitCheckSeq = null
  const reopened = pull?.reopened
  setState({
    cloneProject: {
      openId,
      url: pull?.offer.address ?? "",
      path: reopened?.path ?? "",
      pathEdited: reopened !== undefined,
      startFolder: null,
      name: pull?.name ?? "",
      randomize,
      generatedName: null,
      namePending: randomize,
      submitting: false,
      error: null,
      pr: pull
        ? {
            reference: pull.reference,
            repository: pull.repository,
            incompleteSummary: pull.incompleteSummary,
            hasProjects: pull.hasProjects,
            offer: pull.offer,
            folder: reopened?.folder ?? "free",
            reviewCopy:
              reopened && pull.name.trim() === pull.offer.head_branch
                ? reopened.asked
                : pull.offer.review_copy,
            typed:
              reopened && pull.name.trim() !== pull.offer.head_branch
                ? { name: pull.name.trim(), outlook: reopened.asked }
                : null,
            reviewCopyAgreed: false,
          }
        : null,
    },
  })
  if (randomize) requestCloneAgentName()
  if (reopened) return
  browseApi
    .browse(null)
    .then((res) => {
      if (cloneFormFor(openId)?.startFolder === null) {
        patchCloneProject({ startFolder: res.path }, false)
        const form = cloneFormFor(openId)
        if (form && !form.pathEdited && !form.submitting) lookAtCloneFolder(openId)
      }
    })
    .catch(() => {})
}

export function closeCloneProject(): void {
  if (state.cloneProject) setState({ cloneProject: null })
}

export function setCloneProjectUrl(raw: string): void {
  patchCloneProject({ url: raw }, true)
}

export function setCloneProjectPath(raw: string): void {
  const pr = state.cloneProject?.pr
  if (!pr) {
    patchCloneProject({ path: raw, pathEdited: true }, true)
    return
  }
  // Changing the folder invalidates any in-flight folder check and prior review-copy confirmation.
  cloneCheckSeq++
  patchCloneProject(
    {
      path: raw,
      pathEdited: true,
      ...cancelSubmitCheck(),
      pr: {
        ...pr,
        reviewCopy: pr.offer.review_copy,
        typed: null,
        reviewCopyAgreed: false,
      },
    },
    true,
  )
}

export function setCloneProjectReviewCopyAgreed(agreed: boolean): void {
  const pr = state.cloneProject?.pr
  if (pr) {
    patchCloneProject({ pr: { ...pr, reviewCopyAgreed: agreed }, ...cancelSubmitCheck() }, true)
  }
}

export function chooseExistingProjectForClone(): void {
  const pr = state.cloneProject?.pr
  if (!pr) return
  setState({ pendingPrReference: pr.reference })
  closeCloneProject()
  openNewAgentPicker("from_pr")
}

export function setCloneProjectName(raw: string): void {
  const form = state.cloneProject
  if (!form) return
  const name = sanitizeAgentName(raw)
  const pr =
    form.pr && name.trim() !== form.name.trim()
      ? { ...form.pr, reviewCopyAgreed: false }
      : form.pr
  patchCloneProject(
    {
      name,
      generatedName: generatedNameAfterEdit(name, form.generatedName),
      pr,
      ...cancelSubmitCheck(),
    },
    true,
  )
  if (pr && looksLikeReviewCopy(pr, name) && !form.submitting) lookAtCloneFolder(form.openId)
}

function requestCloneAgentName(): void {
  const form = state.cloneProject
  if (!form) return
  const openId = form.openId
  const request = ++cloneNameRequestSeq
  const current = () =>
    request === cloneNameRequestSeq && cloneFormFor(openId) !== null
  browseApi
    .agentName()
    .then((res) => {
      if (current() && state.cloneProject?.randomize) {
        patchCloneProject(
          {
            name: res.name,
            generatedName: res.name,
            namePending: false,
          },
          false,
        )
      }
    })
    .catch(() => {
      if (current()) patchCloneProject({ namePending: false }, false)
    })
}

export function toggleCloneProjectRandomize(): void {
  const form = state.cloneProject
  if (!form) return
  if (!form.randomize) {
    patchCloneProject({ randomize: true, namePending: true }, true)
    requestCloneAgentName()
    return
  }
  patchCloneProject(
    {
      randomize: false,
      name: draftAfterRandomizeOff(form.name, form.generatedName),
      generatedName: null,
      namePending: false,
    },
    true,
  )
}

/** Submits the clone dialog (either a plain URL clone or a PR repository clone). */
export function submitCloneProject(): void {
  const form = state.cloneProject
  if (!form || form.submitting) return
  if (form.pr) {
    submitCloneProjectForPullRequest(form, form.pr)
    return
  }
  const url = form.url.trim()
  const path = form.path.trim()
  const name = form.name.trim()
  if (url === "" || path === "") return
  patchCloneProject({ submitting: true }, true)
  postCloneProject(form.openId, {
    path,
    clone_url: url,
    agent_name: name,
    random_name: form.randomize,
  })
}

function lookAtCloneFolder(openId: number): void {
  const form = cloneFormFor(openId)
  if (!form?.pr || form.path.trim() === "") return
  const seq = ++cloneCheckSeq
  checkCloneFolder(form, form.pr)
    .then((answer) => {
      const current = cloneFormFor(openId)
      if (seq !== cloneCheckSeq || !current?.pr) return
      const next = foldFolderAnswer(current.pr, answer, current.name)
      if (next) patchCloneProject({ pr: next }, false)
    })
    .catch((e) => {
      if (seq !== cloneCheckSeq || !cloneFormFor(openId)) return
      patchCloneProject({ error: errorNotice(e, "Could not check the folder.") }, false)
    })
}

function checkCloneFolder(form: CloneProjectForm, pr: CloneProjectPr) {
  const name = form.name.trim()
  return sessionsApi.checkCloneDestination({
    path: form.path.trim(),
    host: pr.offer.host,
    owner_repo: pr.offer.owner_repo,
    number: pr.offer.number,
    head_branch: pr.offer.head_branch,
    ...(pr.offer.head_oid ? { head_oid: pr.offer.head_oid } : {}),
    ...(name !== "" && name !== pr.offer.head_branch ? { agent_name: name } : {}),
  })
}

function errorText(e: unknown, fallback: string): string {
  return e instanceof Error && e.message.trim() !== "" ? e.message : fallback
}

// Re-checks the destination before posting; if folder/review-copy state changed, pauses for confirmation.
function submitCloneProjectForPullRequest(form: CloneProjectForm, pr: CloneProjectPr): void {
  if (!pressCanGoAhead(form, pr)) return
  const openId = form.openId
  const seq = ++cloneCheckSeq
  submitCheckSeq = seq
  patchCloneProject({ submitting: true }, true)
  checkCloneFolder(form, pr)
    .then((answer) => {
      const current = cloneFormFor(openId)
      if (seq !== cloneCheckSeq || !current?.pr) return
      submitCheckSeq = null
      const next = foldFolderAnswer(current.pr, answer, current.name)
      if (next) {
        patchCloneProject({ pr: next, submitting: false }, false)
        return
      }
      if (!pressCanGoAhead(current, current.pr)) {
        patchCloneProject({ submitting: false }, false)
        return
      }
      const name = current.name.trim()
      const agreement = reviewCopyAgreement(current.pr, name)
      const snapshot: PrCloneSnapshot = {
        reference: current.pr.reference,
        repository: current.pr.repository,
        incompleteSummary: current.pr.incompleteSummary,
        hasProjects: current.pr.hasProjects,
        offer: current.pr.offer,
        folder: current.pr.folder,
        path: current.path.trim(),
        name,
      }
      postCloneProject(
        openId,
        {
          path: snapshot.path,
          agent_name: name,
          pull_request: {
            host: current.pr.offer.host,
            owner_repo: current.pr.offer.owner_repo,
            number: current.pr.offer.number,
          },
          add_existing: current.pr.folder === "checkout",
          ...(agreement ?? {}),
        },
        snapshot,
      )
    })
    .catch((e) => {
      const current = cloneFormFor(openId)
      if (seq !== cloneCheckSeq || !current) return
      submitCheckSeq = null
      patchCloneProject(
        { submitting: false, error: errorNotice(e, "Could not check the folder.") },
        false,
      )
    })
}

function pressCanGoAhead(form: CloneProjectForm, pr: CloneProjectPr): boolean {
  const name = form.name.trim()
  return (
    name !== "" &&
    isValidAgentName(name) &&
    form.path.trim() !== "" &&
    !reviewCopyBlocksSubmit(pr, name)
  )
}

function postCloneProject(
  openId: number,
  body: Parameters<typeof projectsApi.create>[0],
  pull?: PrCloneSnapshot,
): void {
  const request = ++cloneSubmitSeq
  armCreateFocus({ kind: "clone", request, opId: null, created: [], finished: false })
  const registered = pull ? rememberPrClone(pull) : null
  projectsApi
    .create(body)
    .then((accepted) => {
      // dux's sentence for a clone it keeps no record of is all that tells it.
      if (accepted.kind === "unrecorded") tellUnrecordedSaid(accepted.said)
      const opId = accepted.kind === "unrecorded" ? null : accepted.operation
      const pending = state.pendingCreateFocus
      const scope = cloneFocusFor(request)
      if (pending && scope) {
        if (opId) {
          setState({ pendingCreateFocus: { ...pending, scope: { ...scope, opId } } })
          void followCloneRecord(request, opId)
        } else {
          setState({ pendingCreateFocus: null })
        }
      }
      const entry = registered === null ? undefined : pendingPrClones.get(registered)
      if (entry) entry.opId = opId
      if (cloneFormFor(openId)) closeCloneProject()
    })
    .catch((e) => {
      tellingFailedRecord(e)
      if (registered !== null) pendingPrClones.delete(registered)
      if (cloneFocusFor(request)) setState({ pendingCreateFocus: null })
      // A failed record is a clone that had started.
      const error = errorNotice(
        e,
        e instanceof RecordFailedError
          ? "The clone failed, and dux did not say why. Look at the destination folder before trying again."
          : "Could not start the clone.",
      )
      const current = cloneFormFor(openId)
      if (!current) {
        notifyError(error)
        return
      }
      setState({ cloneProject: { ...current, submitting: false, error } })
    })
}

function rememberPrClone(snapshot: PrCloneSnapshot): number {
  const now = Date.now()
  for (const [id, old] of pendingPrClones) {
    if (now - old.at > PENDING_PR_CLONE_MS) pendingPrClones.delete(id)
  }
  const id = ++pendingPrCloneSeq
  pendingPrClones.set(id, { snapshot, opId: null, at: now })
  return id
}

/** Browses the open folder picker to `path`; resolves with the landed path or null if superseded/closed. */
export function browseDir(path: string | null): Promise<string | null> {
  setState({ browseLoading: true, projectPathInspection: null })
  return runBrowse(path)
}

/** Runs branch and repository preflight inspection for a selected add-project path. */
export function inspectProjectPath(path: string): void {
  setState({
    projectPathInspection: {
      path,
      kind: "repo",
      repoRoot: null,
      gitignoreCandidates: [],
      currentBranch: null,
      warning: null,
      hasCommits: true,
      error: null,
      loading: true,
    },
  })
  projectsApi
    .inspectPath(path)
    .then((res) => {
      if (state.projectPathInspection?.path !== path) return
      setState({
        projectPathInspection: {
          path,
          // Default omitted fields for older servers so version skew never triggers init/unborn prompts.
          kind: res.kind ?? "repo",
          repoRoot: res.repo_root ?? null,
          gitignoreCandidates: res.gitignore_candidates ?? [],
          currentBranch: res.current_branch,
          warning: res.warning,
          hasCommits: res.has_commits !== false,
          error: null,
          loading: false,
        },
      })
    })
    .catch((e) => {
      if (state.projectPathInspection?.path !== path) return
      setState({
        projectPathInspection: {
          path,
          kind: "repo",
          repoRoot: null,
          gitignoreCandidates: [],
          currentBranch: null,
          warning: null,
          hasCommits: true,
          error: errorNotice(e, "Could not inspect the path."),
          loading: false,
        },
      })
    })
}

export function addProject(path: string, name: string): Promise<ConfirmAnswer> {
  return createdChange(
    () => sendProjectAdd({ path, name }),
    projectMaking(path, name),
    "add the project",
    {},
  )
}

function projectMaking(path: string, name: string): Making {
  return { thing: projectToAdd(path, name), verb: "add", done: "added", doing: "adding" }
}

function projectToAdd(path: string, name: string): Prose {
  return name.trim() === ""
    ? prose`the project from ${chip(path)}`
    : prose`the project ${chip(name.trim())}`
}

/** Raises what an add that closed its dialog at once came to; a refusal that
 * says nothing is told in a full sentence rather than as its status. */
function toastAddProjectError(e: unknown): void {
  tellingFailedRecord(e)
  if (e instanceof ReplyError && e.reason === null && spoken(e.said) === null && !e.unsure && !neverSent(e)) {
    notifyError(confirmSentence(e, "add the project"))
    return
  }
  notifyError(errorNotice(e, "Could not add the project."))
}

/** Sends an add whose dialog closed at once; how an add dux took ends is dux's
 * status to tell. */
function addProjectWith(body: CreateProjectBody): void {
  sendProjectAdd(body).then((taken) => {
    if (taken.kind === "unrecorded") tellUnrecordedSaid(taken.said)
  }, toastAddProjectError)
}

/** Sends an add, counted in `projectAddsSent`, and once its answer or the end
 * of its record names the project it made, puts that in `projectAddMade`. The
 * record is read only while the New agent dialog, the one reader of what an
 * add made, is open; it tells nothing, as how an add ends is dux's status. */
function sendProjectAdd(body: CreateProjectBody): Promise<ProjectAddTaken> {
  const add = state.projectAddsSent + 1
  setState({ projectAddsSent: add })
  return projectsApi.create(body).then((taken) => {
    if (taken.project !== null) noteProjectAddMade(add, taken.project)
    else if (taken.kind === "running" && taken.operation !== null) {
      void followProjectAdd(add, taken.operation)
    }
    return taken
  })
}

function noteProjectAddMade(add: number, id: string): void {
  if ((state.projectAddMade?.add ?? 0) > add) return
  setState({ projectAddMade: { add, id } })
}

// Reads of an add's record that may fail in a row before the add stops being followed.
const PROJECT_ADD_FOLLOW_TRIES = 5

/** Reads the add's record until it ends, then notes the project it made, if any. */
async function followProjectAdd(add: number, opId: string): Promise<void> {
  let failures = 0
  while (failures < PROJECT_ADD_FOLLOW_TRIES && state.newAgentPickerOpen) {
    try {
      const view = await projectsApi.operation(opId, CLONE_RECORD_WAIT_SECONDS)
      failures = 0
      const made = Array.isArray(view.created) ? view.created[0] : undefined
      if (made !== undefined && view.state !== "failed") {
        noteProjectAddMade(add, made)
        return
      }
      if (view.state === "succeeded" || view.state === "failed" || view.state === "partial") return
    } catch (e) {
      if (e instanceof ProjectsApiError && e.reason === "unknown" && e.subject === "operation") return
      failures += 1
    }
    await pause(CLONE_RECORD_PAUSE_MS)
  }
}

/** Checks out the repository's default branch server-side and registers the project. */
export function addProjectCheckoutDefault(path: string, name: string): void {
  addProjectWith({ path, name, checkout_default: true })
}

/** Creates an empty initial commit in an unborn repository and registers the project. */
export function addProjectCreateInitialCommit(path: string, name: string): void {
  addProjectWith({ path, name, create_initial_commit: true })
}

/** Runs `git init`, seeds `.gitignore`, creates an initial commit, and registers a plain folder. */
export function initProject(path: string, name: string): void {
  addProjectWith({ path, name, init_repo: true })
}

export function openRemoveProject(projectId: string): void {
  setState({ removeProjectTarget: projectId })
}

export function closeRemoveProject(): void {
  setState({ removeProjectTarget: null })
}

export function removeProject(
  projectId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(projectsApi.remove(projectId, accepted), (e) =>
    notifyError(errorText(e, "Could not remove the project.")),
  )
}

export function openDeleteProject(projectId: string): void {
  setState({ deleteProjectTarget: projectId })
}

export function closeDeleteProject(): void {
  setState({ deleteProjectTarget: null })
}

/** Removes a project, its agents, and their worktrees from disk (unlike `removeProject`). */
export function deleteProject(
  projectId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(projectsApi.deleteWithWorktrees(projectId, accepted), (e) =>
    notifyError(errorText(e, "Could not delete the project.")),
  )
}

/** What a project-settings save came to. `still-writing` closes the form and
 * leaves the end to dux's own status; `stopped` keeps it open, shows dux's
 * sentence, and names the field that stopped it with the fields dux wrote in
 * `done` and the ones it never tried in `notTried`. */
export type ProjectSaveResult =
  | { kind: "saved" }
  | { kind: "still-writing" }
  | { kind: "unchanged" }
  | {
      kind: "stopped"
      tone: "error" | "warning"
      said: string | Prose
      field: string | null
      done: string[]
      notTried: string[]
      /** True when the sentence needs a look: dux wrote only part of the save,
       * or could not write it, so a notice stays until dismissed. */
      sticky: boolean
    }

/** Applies a tri-state project settings PATCH (omitted = untouched, null = clear). */
export async function updateProjectSettings(
  projectId: string,
  patch: PatchProjectBody,
  subject: ProjectSettingsSubject = "settings",
): Promise<ProjectSaveResult> {
  const projectName =
    state.spine?.projects.find((p) => p.id === projectId)?.name ?? projectId
  if (Object.keys(patch).length === 0) {
    notifyInfo(projectSettingsUnchanged(projectName, subject))
    return { kind: "unchanged" }
  }
  try {
    const taken = await projectsApi.patch(projectId, patch)
    if (taken.kind === "saved") {
      notifySuccess(projectSettingsSaved(projectName, patch))
      return { kind: "saved" }
    }
    if (taken.kind === "still-writing") return { kind: "still-writing" }
    if (taken.kind === "unrecorded") {
      tellUnrecordedSaid(taken.said)
      return { kind: "still-writing" }
    }
    if (taken.endedPartly && taken.operation !== null) {
      tellingOperation(taken.operation)
    }
    // The form stays open on the edits dux did not try, showing its sentence.
    return {
      kind: "stopped",
      tone: "warning",
      said:
        taken.said ??
        (taken.endedPartly
          ? prose`dux ended the save of the ${subject} for project ${chip(projectName)} with only part of it made, and did not try to save the rest. Look at them, then save again.`
          : prose`dux is still writing part of the ${subject} for project ${chip(projectName)} to config.toml, and did not try to save the rest. Look at them, then save again.`),
      field: taken.field,
      done: taken.done,
      notTried: taken.notTried,
      sticky: taken.endedPartly,
    }
  } catch (e) {
    tellingFailedRecord(e)
    return {
      kind: "stopped",
      tone: "error",
      said: errorNotice(e, "Could not update project settings."),
      field: e instanceof ReplyError ? e.field : null,
      done: e instanceof ReplyError ? (e.stopped?.done ?? []) : [],
      notTried: e instanceof ReplyError ? (e.stopped?.notTried ?? []) : [],
      sticky:
        e instanceof RecordFailedError ||
        (e instanceof ReplyError && (e.reason === "half-saved" || e.reason === "failed")),
    }
  }
}

export function pullProject(projectId: string): void {
  projectsApi
    .pull(projectId)
    .catch((e) => notifyError(errorNotice(e, "Could not pull the project. Try again.")))
}

export function openCheckoutDefaultBranch(projectId: string): void {
  setState({ checkoutDefaultBranchTarget: projectId })
}

export function closeCheckoutDefaultBranch(): void {
  setState({ checkoutDefaultBranchTarget: null })
}

export function checkoutDefaultBranch(projectId: string): Promise<ConfirmAnswer> {
  return confirmedChange(projectsApi.checkoutDefault(projectId), "check out the default branch", {
    project: projectNamed(projectId),
  })
}

// Bumped on every open/close so stale branch-listing replies from earlier opens are ignored.
let changeBaseBranchOpenToken = 0

/** Opens the Change base branch picker and fetches the project's branch list. */
export function openChangeBaseBranch(projectId: string): void {
  const token = ++changeBaseBranchOpenToken
  const current = () =>
    token === changeBaseBranchOpenToken &&
    state.changeBaseBranchTarget === projectId
  setState({
    changeBaseBranchTarget: projectId,
    changeBaseBranchListing: { kind: "loading" },
  })
  projectsApi
    .branches(projectId)
    .then((reply) => {
      if (!current()) return
      setState({
        changeBaseBranchListing: {
          kind: "loaded",
          branches: reply.branches,
          fetched: reply.fetched,
          fetchError: reply.fetch_error ?? null,
        },
      })
    })
    .catch((e) => {
      if (!current()) return
      setState({
        changeBaseBranchListing: {
          kind: "failed",
          message: errorNotice(e, "Could not list the branches."),
        },
      })
    })
}

export function closeChangeBaseBranch(): void {
  changeBaseBranchOpenToken++
  setState({
    changeBaseBranchTarget: null,
    changeBaseBranchListing: { kind: "loading" },
  })
}

export function changeBaseBranch(projectId: string, branch: string): Promise<ConfirmAnswer> {
  return confirmedChange(
    projectsApi.changeBaseBranch(projectId, branch),
    "change the base branch",
    { project: projectNamed(projectId) },
  )
}

export function openProjects(): void {
  setState({ projectsDialogOpen: true })
}

export function closeProjects(): void {
  setState({ projectsDialogOpen: false })
}

/** Opens the managed-worktree adoption dialog and fetches the project's worktree list. */
export function openAttachWorktree(
  projectId: string,
  fromPicker = false,
): void {
  setState({
    attachWorktreeTarget: projectId,
    attachWorktreeEntries: [],
    attachWorktreeLeftovers: [],
    attachWorktreePersons: [],
    attachWorktreeUnknown: [],
    attachWorktreeLoading: true,
    attachWorktreeError: null,
    attachWorktreeFromPicker: fromPicker,
  })
  loadProjectWorktrees(projectId)
}

let worktreeReadSeq = 0

function loadProjectWorktrees(projectId: string): void {
  const seq = ++worktreeReadSeq
  projectsApi
    .worktrees(projectId)
    .then((res) => {
      if (seq !== worktreeReadSeq || state.attachWorktreeTarget !== projectId) return
      setState({
        attachWorktreeEntries: res.entries,
        attachWorktreeLeftovers: (res.leftovers ?? []).map(normalizeLeftover),
        attachWorktreePersons: res.persons,
        attachWorktreeUnknown: res.unknown,
        attachWorktreeLoading: false,
        attachWorktreeError: null,
      })
    })
    .catch((e) => {
      if (seq !== worktreeReadSeq || state.attachWorktreeTarget !== projectId) return
      setState({
        attachWorktreeLoading: false,
        attachWorktreeError: errorNotice(e, "Could not list the worktrees."),
      })
    })
}

let worktreeCountsSeq = 0
let worktreeCountsFailed = false

/** Fetches per-project worktree counts for picker labels; failures clear stale counts to null. */
export function loadProjectWorktreeCounts(): void {
  const seq = ++worktreeCountsSeq
  projectsApi
    .worktreeCounts()
    .then((res) => {
      if (seq === worktreeCountsSeq) {
        worktreeCountsFailed = false
        setState({ projectWorktreeCounts: res.counts })
      }
    })
    .catch(() => {
      if (seq === worktreeCountsSeq) {
        worktreeCountsFailed = true
        setState({ projectWorktreeCounts: null })
      }
    })
}

export function openDeleteWorktree(
  projectId: string,
  entry: ProjectWorktreeEntryView,
): void {
  setState({ deleteWorktreeTarget: { projectId, entry } })
}

export function closeDeleteWorktree(): void {
  setState({ deleteWorktreeTarget: null })
}

function refreshWorktreeManager(projectId: string): void {
  if (state.attachWorktreeTarget === projectId) {
    loadProjectWorktrees(projectId)
  }
  loadProjectWorktreeCounts()
}

/** Removes a worktree the manager lists, reports the server's outcome, and refreshes the
 * listing; `makerUnknown` says the person confirmed one dux cannot tell it made. */
export function deleteProjectWorktree(
  projectId: string,
  worktreePath: string,
  deleteBranch: boolean,
  makerUnknown = false,
): Promise<ConfirmAnswer> {
  return projectsApi.deleteWorktree(projectId, worktreePath, deleteBranch, makerUnknown).then(
    (reply): ConfirmAnswer => {
      const report = worktreeDeleteReport(worktreePath, reply)
      notify(report.tone, report.message, { sticky: report.sticky })
      if (state.attachWorktreeTarget === projectId) {
        setState({
          attachWorktreeEntries: state.attachWorktreeEntries.filter(
            (entry) => entry.worktree_path !== worktreePath,
          ),
        })
      }
      refreshWorktreeManager(projectId)
      return { kind: "went" }
    },
    (e: unknown): ConfirmAnswer => {
      if (e instanceof ReplyError && e.kind === "partly-done") {
        if (
          e.stopped?.done.includes("worktree") &&
          state.attachWorktreeTarget === projectId
        ) {
          setState({
            attachWorktreeEntries: state.attachWorktreeEntries.filter(
              (entry) => entry.worktree_path !== worktreePath,
            ),
          })
        }
        refreshWorktreeManager(projectId)
        notifyWarning(errorNotice(e, "The worktree was only partly removed."), {
          sticky: true,
        })
        return { kind: "went" }
      }
      refreshWorktreeManager(projectId)
      // Programs in the worktree: the question takes the place of the refusal.
      if (e instanceof ProjectsApiError && e.stopPrograms !== null) {
        askStopPrograms(e.stopPrograms)
        return { kind: "went" }
      }
      return refusedChange(e, "remove the worktree", {})
    },
  )
}

// The key of the stop "Stop and delete" started, once the server named it,
// and the finals that landed while the request was still on its way.
let stopProgramsKey: string | null = null
const stopProgramsEndedEarly = new Set<string>()

/** Opens the question a worktree kept for the programs in it puts, unless
 * one is already open or a settle this page heard already closed it. */
export function askStopPrograms(ask: StopProgramsAsk): void {
  if (state.stopProgramsAsk !== null) return
  for (const settle of heardSettles.values()) {
    if (settlesStopPrograms(settle, ask.target)) return
  }
  setState({ stopProgramsAsk: ask, stopProgramsBusy: false })
}

export function closeStopPrograms(): void {
  stopProgramsKey = null
  stopProgramsEndedEarly.clear()
  setState({ stopProgramsAsk: null, stopProgramsBusy: false })
}

// The newest settle this page heard for each worktree and each project. A
// question and the settle that closes it travel on separate channels, so the
// settle may land first; the question then never opens.
const heardSettles = new Map<string, HeardSettle>()

/** The question was settled on some surface, its worktree is being removed,
 * or its project is gone: close it here, unless this page is waiting for its
 * own stop, or it was asked after that settle. */
function stopProgramsSettled(key: string): void {
  const settle = readSettle(key)
  if (settle === null) return
  const about = `${settle.of}:${settle.about}`
  const known = heardSettles.get(about)
  if (known === undefined || known.run !== settle.run || known.turn < settle.turn) {
    heardSettles.set(about, settle)
  }
  const ask = state.stopProgramsAsk
  if (ask === null || state.stopProgramsBusy) return
  if (settlesStopPrograms(settle, ask.target)) closeStopPrograms()
}

/** After the events connection came back, or the page came back from the
 * back/forward cache: a settle announced meanwhile was never heard, so ask
 * dux whether this question still stands. A settled question closes; one dux
 * can no longer place closes and says so; one that stands, or a check that
 * fails, stays open, and pressing Stop and delete then gets dux's own answer. */
function recheckStopPrograms(): void {
  const ask = state.stopProgramsAsk
  if (ask === null || state.stopProgramsBusy) return
  const { project_id, folder, asked } = ask.target
  const stillAsking = () => state.stopProgramsAsk === ask && !state.stopProgramsBusy
  projectsApi.stopProgramsStanding(project_id, folder, asked).then(
    (standing) => {
      if (!stillAsking() || standing === "stands") return
      closeStopPrograms()
      if (standing === "unknown") {
        notifyInfo(
          prose`dux can no longer tell whether the question about the programs in the worktree at ${chip(folder)} still stands, so it was closed. Remove the worktree from the worktree manager to be asked again.`,
        )
      }
    },
    (e: unknown) => {
      // dux no longer has the project, so nothing can answer the question.
      const projectGone = e instanceof ReplyError && e.reason === "unknown" && e.subject === "project"
      if (stillAsking() && projectGone) closeStopPrograms()
    },
  )
}

function stopProgramsEnded(key: string): void {
  if (!state.stopProgramsBusy) return
  if (key === stopProgramsKey) closeStopPrograms()
  else if (stopProgramsKey === null) stopProgramsEndedEarly.add(key)
}

/** Keeps the worktree: nothing is stopped or deleted, and dux says so. */
export function keepStopProgramsWorktree(): void {
  const ask = state.stopProgramsAsk
  if (ask === null) return
  closeStopPrograms()
  const { asked, project_id, folder } = ask.target
  projectsApi.keepWorktree(project_id, asked, folder).catch((e: unknown) => {
    // The dialog is already closed; a settled question is news, not a failure.
    if (answersSettledQuestion(e)) notifyWarning(errorNotice(e, "Could not keep the worktree."))
    else notifyError(errorNotice(e, "Could not keep the worktree."))
  })
}

/** Whether dux refused an answer because the question it answers was settled
 * since it was asked. */
function answersSettledQuestion(e: unknown): boolean {
  return e instanceof ReplyError && e.reason === "changed" && e.subject === "worktree"
}

/** Stops exactly the programs the question named and deletes the worktree.
 * The answer is dux's to the request: `went` once the stop is under way, when
 * the dialog stays busy until the stop's final lands. `accepted` goes ahead
 * over exactly the attached devices an earlier refusal named. */
export function stopProgramsAndDeleteWorktree(
  accepted: readonly string[] | null,
): Promise<ConfirmAnswer> {
  const ask = state.stopProgramsAsk
  if (ask === null) return Promise.resolve({ kind: "gone", message: null })
  // A stop already under way is the answer to a second press too.
  if (state.stopProgramsBusy) return Promise.resolve({ kind: "went" })
  setState({ stopProgramsBusy: true })
  const { asked, project_id, folder, delete_branch, maker_unknown, programs } = ask.target
  return projectsApi
    .stopProgramsAndDeleteWorktree(
      project_id,
      asked,
      folder,
      delete_branch,
      maker_unknown,
      programs,
      accepted,
    )
    .then(
      ({ key }): ConfirmAnswer => {
        if (state.stopProgramsAsk !== ask) return { kind: "went" }
        if (key === null || stopProgramsEndedEarly.has(key)) closeStopPrograms()
        else stopProgramsKey = key
        return { kind: "went" }
      },
      (e: unknown): ConfirmAnswer => {
        const answer = refusedChange(e, "stop the programs in the worktree", {
          project: projectNamed(project_id),
        })
        // A question settled since it was asked has nothing left to answer:
        // the dialog closes and the sentence is raised as a status.
        if (answersSettledQuestion(e)) {
          if (state.stopProgramsAsk === ask) closeStopPrograms()
          return { kind: "gone", message: confirmSentence(e, "stop the programs in the worktree") }
        }
        if (state.stopProgramsAsk === ask) {
          // A target dux no longer knows closes the question; any other
          // refusal leaves it open for the dialog to show.
          if (answer.kind === "gone") closeStopPrograms()
          else setState({ stopProgramsBusy: false })
        }
        return answer
      },
    )
}

export function openDeleteLeftover(
  projectId: string,
  folder: LeftoverFolderView,
): void {
  setState({ deleteLeftoverTarget: { projectId, folder } })
}

export function closeDeleteLeftover(): void {
  setState({ deleteLeftoverTarget: null })
}

/** Deletes a leftover worktree folder and chosen kept branches, then refreshes the listing. */
export function deleteLeftoverFolder(
  projectId: string,
  path: string,
  deleteBranches: string[],
): Promise<ConfirmAnswer> {
  return projectsApi.deleteLeftoverFolder(projectId, path, deleteBranches).then(
    (reply): ConfirmAnswer => {
      const report = leftoverDeleteReport(reply)
      notify(report.tone, report.message)
      if (state.attachWorktreeTarget === projectId) {
        setState({
          attachWorktreeLeftovers: state.attachWorktreeLeftovers.filter(
            (folder) => folder.path !== path,
          ),
        })
      }
      refreshWorktreeManager(projectId)
      return { kind: "went" }
    },
    (e: unknown): ConfirmAnswer => {
      if (e instanceof ReplyError && e.kind === "partly-done") {
        if (
          e.stopped?.done.includes("folder") &&
          state.attachWorktreeTarget === projectId
        ) {
          setState({
            attachWorktreeLeftovers: state.attachWorktreeLeftovers.filter(
              (folder) => folder.path !== path,
            ),
          })
        }
        refreshWorktreeManager(projectId)
        notifyWarning(
          errorNotice(e, "The left-over folder was only partly deleted."),
          { sticky: true },
        )
        return { kind: "went" }
      }
      refreshWorktreeManager(projectId)
      return refusedChange(e, "delete the left-over folder", {})
    },
  )
}

export function closeAttachWorktree(): void {
  setState({
    attachWorktreeTarget: null,
    attachWorktreeEntries: [],
    attachWorktreeLeftovers: [],
    attachWorktreePersons: [],
    attachWorktreeUnknown: [],
    attachWorktreeLoading: false,
    attachWorktreeError: null,
    attachWorktreeFromPicker: false,
    deleteWorktreeTarget: null,
    deleteLeftoverTarget: null,
  })
}

/** Adopts a managed worktree as a new agent and arms create-focus for it. */
export function attachWorktree(
  projectId: string,
  worktreePath: string,
  name: string,
): Promise<ConfirmAnswer> {
  armCreateFocus({ kind: "project", projectId })
  return createdChange(
    () =>
      sessionsApi.create({
        kind: "from_worktree",
        project_id: projectId,
        worktree_path: worktreePath,
        name,
      }),
    agentMaking(name),
    "create the agent",
    { project: projectNamed(projectId) },
  )
}

export function openCreateAgent(projectId: string): void {
  openNameDialog({ kind: "new", projectId })
}

export function openForkAgent(sessionId: string): void {
  openNameDialog({ kind: "fork", sessionId })
}

/** Opens the from-PR dialog (`projectId: null` uses the reference-first flow). */
export function openCreateAgentFromPr(projectId: string | null): void {
  openNameDialog({ kind: "pr", projectId })
}

function requestAgentName(): void {
  browseApi
    .agentName()
    .then((res) => {
      if (state.createAgentTarget !== null && state.createAgentRandomize) {
        setState({
          createAgentDraft: res.name,
          createAgentGeneratedName: res.name,
          createAgentNamePending: false,
          ...retireInFlightPrResolve(),
        })
      }
    })
    .catch(() => {
      if (state.createAgentTarget !== null) {
        setState({ createAgentNamePending: false })
      }
    })
}

function openNameDialog(target: CreateAgentTarget): void {
  if (isWorkspaceUnreachable(state)) return
  // Never pre-check randomize in PR mode, where a pet name would override the PR branch.
  const randomize =
    target.kind !== "pr" &&
    (state.bootstrap?.randomize_agent_names_by_default ?? false)
  setState({
    createAgentTarget: target,
    createAgentDraft: "",
    createAgentRandomize: randomize,
    createAgentCopyChanges:
      state.bootstrap?.copy_uncommitted_changes_by_default ?? false,
    createAgentCopyWarning: null,
    createAgentUncommittedFiles: null,
    createAgentGeneratedName: null,
    createAgentNamePending: randomize,
    createAgentPrInput:
      target.kind === "pr" ? (state.pendingPrReference ?? "") : "",
    createAgentPrResolving: false,
    createAgentSubmitting: false,
    createAgentRefusal: null,
    createAgentPrError: null,
    createAgentPrRequestId: null,
    pendingPrReference: null,
  })
  if (randomize) requestAgentName()
  if (target.kind === "new") requestCopyWarning(target)
}

// Reads whether creating in the project would start the agent behind origin to copy
// its checkout's changes, and how many files it has uncommitted; a failed read shows no warning, as the create's own status
// still says where the agent started.
function requestCopyWarning(target: CreateAgentTarget & { kind: "new" }): void {
  projectsApi
    .newAgentOutlook(target.projectId)
    .then((outlook) => {
      if (state.createAgentTarget === target) {
        setState({
          createAgentCopyWarning: outlook.copy_changes_warning ?? null,
          createAgentUncommittedFiles: outlook.uncommitted_files ?? null,
        })
      }
    })
    .catch((err) => console.warn("[dux] new-agent outlook read failed", err))
}

export function closeCreateAgent(): void {
  setState({
    createAgentTarget: null,
    createAgentDraft: "",
    createAgentRandomize: false,
    createAgentGeneratedName: null,
    createAgentNamePending: false,
    createAgentPrInput: "",
    createAgentPrResolving: false,
    createAgentSubmitting: false,
    createAgentRefusal: null,
    createAgentPrError: null,
    createAgentReviewCopy: null,
    createAgentCopyWarning: null,
    createAgentUncommittedFiles: null,
    createAgentPrRequestId: null,
  })
}

/** Stashes a typed PR reference across a trip through the project picker. */
export function setPendingPrReference(reference: string | null): void {
  setState({ pendingPrReference: reference })
}

function retireInFlightPrResolve(): Partial<DuxState> {
  if (state.createAgentPrRequestId === null) return {}
  return { createAgentPrRequestId: null, createAgentPrResolving: false }
}

/** Updates the unsanitized PR reference field and cancels any in-flight resolve. */
export function setCreateAgentPrInput(raw: string): void {
  setState({
    createAgentPrInput: raw,
    createAgentPrError: null,
    ...retireInFlightPrResolve(),
  })
}

export function setCreateAgentDraft(raw: string): void {
  const draft = sanitizeAgentName(raw)
  const generated = generatedNameAfterEdit(draft, state.createAgentGeneratedName)
  setState({
    createAgentDraft: draft,
    createAgentGeneratedName: generated,
    ...retireInFlightPrResolve(),
  })
}

export function toggleCreateAgentCopyChanges(): void {
  setState({ createAgentCopyChanges: !state.createAgentCopyChanges })
}

export function toggleCreateAgentRandomize(): void {
  if (!state.createAgentRandomize) {
    setState({
      createAgentRandomize: true,
      createAgentNamePending: true,
      ...retireInFlightPrResolve(),
    })
    requestAgentName()
  } else {
    setState({
      createAgentRandomize: false,
      createAgentDraft: draftAfterRandomizeOff(
        state.createAgentDraft,
        state.createAgentGeneratedName,
      ),
      createAgentGeneratedName: null,
      createAgentNamePending: false,
      ...retireInFlightPrResolve(),
    })
  }
}

/** Creates a new agent in `projectId` (blank name auto-generates). */
export function createAgent(
  projectId: string,
  name: string,
  copyUncommittedChanges?: boolean,
  useExistingBranch?: boolean,
): Promise<ConfirmAnswer> {
  return createdChange(
    () =>
      sessionsApi.create({
        kind: "new",
        project_id: projectId,
        name,
        copy_uncommitted_changes: copyUncommittedChanges,
        use_existing_branch: useExistingBranch,
      }),
    agentMaking(name),
    "create the agent",
    { project: projectNamed(projectId) },
  )
}

function agentToCreate(name: string): Prose {
  return name === "" ? prose`the agent` : prose`the agent ${chip(name)}`
}

/** What a create's failed request came to, for the dialog that asked for it:
 * the dialog's target gone, not known whether `made` was `done` (it may be in
 * the list, and dux's sentence says why when it gave one), or dux's sentence
 * for a create it did not make. */
function createAnswer(
  e: unknown,
  made: Prose,
  done: string,
  what: string,
  targets: GoneTargets,
): ConfirmAnswer {
  tellingFailedRecord(e)
  const gone = goneTarget(e, targets)
  if (gone !== null) return { kind: "gone", message: goneSentence(gone) }
  if (mayHaveBeenMade(e)) {
    const said = e instanceof ReplyError ? saidSentence(e.said) : null
    return {
      kind: "refused",
      message:
        said === null
          ? prose`It is not known whether ${made} was ${done}, because no answer from dux says so. Look in the list before trying again.`
          : prose`It is not known whether ${made} was ${done}. ${said} Look in the list before trying again.`,
      notice: "warning",
    }
  }
  return { kind: "refused", message: confirmSentence(e, what), notice: "error" }
}

// Longer than any sentence dux sends: a body past it is a page or a dump.
const SERVER_REASON_MAX_CHARS = 300

/** True for a trimmed plain body that is a proxy's HTML page or a dump rather
 * than a sentence. */
function notASentence(text: string): boolean {
  return text.startsWith("<") || [...text].length > SERVER_REASON_MAX_CHARS
}

/** dux's sentence set in one of the app's: a plain one gets a capital (dux's
 * own name keeps its spelling), and every one ends with one full stop. Null
 * for a plain body that is a proxy's HTML page or a dump rather than a sentence. */
function saidSentence(said: string | Prose | null): string | Prose | null {
  if (said === null) return null
  if (typeof said !== "string") {
    const ended = endProse(said)
    return ended.length === 0 ? null : ended
  }
  const text = said.trim()
  if (text === "" || notASentence(text)) return null
  const opened = text.startsWith("dux") ? text : text.charAt(0).toUpperCase() + text.slice(1)
  return /[.!?]$/.test(opened) ? opened : `${opened}.`
}

/** What a create makes, and its verb in the forms its sentences need. */
interface Making {
  /** "the agent `x`" */
  thing: Prose
  /** "create" */
  verb: string
  /** "created" */
  done: string
  /** "creating" */
  doing: string
}

function agentMaking(name: string): Making {
  return { thing: agentToCreate(name), verb: "create", done: "created", doing: "creating" }
}

/** Sends a create, giving it the app's wait for a new agent, and answers the
 * dialog that asked for it; a create dux took says what dux did ("dux created
 * the agent `x`", or "dux is creating" it while its record runs), for a person
 * who left the dialog first. */
function createdChange(
  send: () => Promise<Accepted>,
  making: Making,
  what: string,
  targets: GoneTargets,
): Promise<ConfirmAnswer> {
  return outwaited(
    (waited) =>
      send().then(
        (taken): ConfirmAnswer => tookIt(taken, making, waited),
        (e: unknown) => createAnswer(e, making.thing, making.done, what, targets),
      ),
    makingUnanswered(making),
  )
}

/** A create dux took, saying what dux did: made it, or is making it while its
 * record runs; how a record ends that is not over, or is over without wholly
 * making it, is dux's status to tell, and so is all of a create dux took after
 * the app's wait. One dux took without a record is told at once in dux's
 * sentence, which nothing else tells. */
function tookIt(taken: Accepted, { thing, done, doing }: Making, waited: Waited): ConfirmAnswer {
  if (taken.kind === "unrecorded") waited.unrecorded(taken.said)
  if (waited.late()) return { kind: "went" }
  if (taken.kind === "made") return { kind: "went", made: prose`dux ${done} ${thing}.` }
  if (taken.kind !== "running") return { kind: "went" }
  return { kind: "went", made: prose`dux is ${doing} ${thing}.` }
}

/** The notice for a create the app stopped waiting for after `seconds`. */
function makingUnanswered(making: Making): (seconds: string) => Prose {
  return (seconds) =>
    prose`The server has not answered the request to ${making.verb} ${making.thing} after ${seconds} seconds. It may still appear in the list, so look there before ${making.doing} it again.`
}

let createWaits = 0

/** What working out an answer under `outwaited` may ask of the wait. */
interface Waited {
  /** True once the app's wait has passed. */
  late: () => boolean
  /** Shows dux's sentence for a request it took without a record, in place
   * of the notice that said dux had not answered once that was raised. */
  unrecorded: (said: string) => void
}

/** The answer `answer` resolves, unless the app's wait for a new agent passes
 * first: then the dialog is freed (`unanswered`), the notice `unanswered`
 * words is raised, and the request runs on. Its late answer takes that
 * notice's place: what it came to, or no notice when dux's status tells it.
 * The notices go under `noticeId` when one is given. No warning is raised
 * when `reopened()` is true as the wait passes. A wait of 0 waits for ever. */
function outwaited(
  answer: (waited: Waited) => Promise<ConfirmAnswer>,
  unanswered: (seconds: string) => Prose,
  noticeId?: string,
  reopened?: () => boolean,
): Promise<ConfirmAnswer> {
  const wait = newAgentRequestTimeoutMs()
  const id = noticeId ?? `create-wait:#${String(++createWaits)}`
  let late = false
  let told = false
  const answering = answer({
    late: () => late,
    unrecorded: (said) => {
      told = true
      tellUnrecordedSaid(said, late ? id : undefined)
    },
  })
  if (wait <= 0) return answering
  return new Promise((resolve, reject) => {
    const deadline = setTimeout(() => {
      late = true
      if (!reopened?.()) notifyWarning(unanswered(String(Math.round(wait / 1000))), { id })
      // A fault after the wait is reported below, so whoever awaits the late
      // answer gets none rather than the fault a second time.
      resolve({ kind: "unanswered", later: answering.catch(() => new Promise<ConfirmAnswer>(() => {})) })
    }, wait)
    void answering.then(
      (answered) => {
        clearTimeout(deadline)
        if (!late) resolve(answered)
        else if (told) return
        else if (!raiseCreateAnswer(answered, id)) dismissNotification(id)
      },
      // A fault in the app is no answer from dux: it goes on to the dialog at
      // once, or after the wait to the page's report of an unhandled rejection,
      // whether or not anyone still awaits the late answer.
      (fault: unknown) => {
        clearTimeout(deadline)
        if (!late) reject(fault)
        else throw fault
      },
    )
  })
}

/** Confirms attaching to an existing branch and retries agent creation with
 * `use_existing_branch: true`; the New agent form under the prompt closes once
 * dux takes the create, unless the person changed it or another form took its
 * place meanwhile. */
export async function confirmCreateWithExistingBranch(): Promise<ConfirmAnswer> {
  const target = state.existingBranchTarget
  if (!target) return { kind: "gone", message: null }
  const form = state.createAgentTarget
  const sent = createFormHolds()
  const closeForm = (answer: ConfirmAnswer): ConfirmAnswer => {
    if (answer.kind === "went" && form?.kind === "new" && createFormStillHolds(sent)) {
      closeCreateAgent()
    }
    return answer
  }
  const answer = await createAgent(target.projectId, target.name, target.copyChanges, true)
  if (answer.kind === "unanswered") return { kind: "unanswered", later: answer.later.then(closeForm) }
  return closeForm(answer)
}

// Identity token for the New agent form's latest create.
let newAgentCreate: object | null = null
let unnamedNewAgentCreates = 0

/** Keeps the New agent form busy until dux answers its create, or the app's
 * wait for it passes: a create dux took closes the form, a branch that already
 * exists opens its prompt over the form as it was, and any other answer closes
 * the form and is raised as a notice. A create the form no longer waits for,
 * because the wait passed or another create was sent, is warned of under the
 * create's own id; dux's late take removes that warning and closes the form
 * only while it still holds what was sent, and dux's late refusal is told in
 * its place. */
function submitNewAgent(projectId: string, name: string, copyChanges: boolean): void {
  if (state.createAgentSubmitting) return
  const form = state.createAgentTarget
  const sent = createFormHolds()
  const stillOpen = () => state.createAgentTarget === form
  const create = {}
  newAgentCreate = create
  const making = agentMaking(name)
  const id =
    name === ""
      ? `new-agent-create:${projectId}:#${String(++unnamedNewAgentCreates)}`
      : `new-agent-create:${projectId}:${name}`
  setState({ createAgentSubmitting: true })
  // A fault in the app is no answer from dux: the form is freed and the fault
  // goes on to whoever reports it.
  const free = (fault: unknown): never => {
    if (stillOpen()) setState({ createAgentSubmitting: false })
    throw fault
  }
  const answer = (waited: Waited) =>
    sessionsApi
      .createFollowed({
        kind: "new",
        project_id: projectId,
        name,
        copy_uncommitted_changes: copyChanges,
      })
      .then(
        (taken): ConfirmAnswer => tookIt(taken, making, waited),
        (e: unknown): ConfirmAnswer => {
          tellingFailedRecord(e)
          const conflict = existingBranchConflict(e)
          if (waited.late() || newAgentCreate !== create) return forgottenCreateAnswer(name, e, conflict)
          if (conflict) {
            setState({
              existingBranchTarget: { projectId, name, copyChanges, location: conflict.location },
            })
            return { kind: "refused", message: confirmSentence(e, "create the agent"), notice: null }
          }
          return { kind: "refused", message: errorNotice(e, "Could not create the agent."), notice: "error" }
        },
      )
  void outwaited(answer, makingUnanswered(making), id).then((answered) => {
    const current = newAgentCreate === create
    if (current) newAgentCreate = null
    if (answered.kind === "unanswered") {
      if (stillOpen()) setState({ createAgentSubmitting: false })
      closeFormOnLateTake(answered.later, sent)
      return
    }
    if (!current) {
      if (answered.kind !== "went") raiseCreateAnswer(answered, id)
      return
    }
    if (answered.kind === "went") {
      if (stillOpen()) closeCreateAgent()
      return
    }
    if (answered.kind === "refused" && answered.notice === null) {
      if (stillOpen()) setState({ createAgentSubmitting: false })
      return
    }
    if (stillOpen()) closeCreateAgent()
    raiseCreateAnswer(answered)
  }, free)
}

/** The refusal of a create over an existing branch, for a person no prompt
 * asks any more. */
function existingBranchRefusal(conflict: ExistingBranchConflict): Prose {
  return prose`The agent ${chip(conflict.name)} was not created, because a branch of that name already exists. Creating it again from New agent will offer to attach to that branch.`
}

/** What a create the New agent form stopped waiting for came to, as the notice
 * that tells it. */
function forgottenCreateAnswer(
  name: string,
  e: unknown,
  conflict: ExistingBranchConflict | null,
): ConfirmAnswer {
  if (conflict) return { kind: "refused", message: existingBranchRefusal(conflict), notice: "error" }
  const lower = agentToCreate(name)
  if (createLeftUnknown(e)) {
    const said = e instanceof SessionsApiError && e.body === null ? plainSentence(e.said) : null
    if (said !== null && e instanceof ReplyError) {
      return {
        kind: "refused",
        message: prose`The server answered the request to create ${lower} with an error (HTTP ${String(e.status)}): ${said} Look in the list before creating it again.`,
        notice: "warning",
      }
    }
    const why =
      e instanceof ReplyError
        ? noReplyCame(e)
          ? "The server could not be reached."
          : `The server answered with an error (HTTP ${String(e.status)}).`
        : e instanceof Error && e.message !== ""
          ? e.message
          : "No answer came back."
    return {
      kind: "refused",
      message: prose`It is not known whether ${lower} was created. ${why} The agent may still appear in the list, so look there before creating it again.`,
      notice: "warning",
    }
  }
  const agent = name === "" ? prose`The agent` : prose`The agent ${chip(name)}`
  return {
    kind: "refused",
    message: prose`${agent} was not created. ${errorNotice(e, "The server refused it.")}`,
    notice: "error",
  }
}

function noReplyCame(e: ReplyError): boolean {
  return isUnansweredReason(e.reason)
}

/** True when what dux answered a create leaves it unknown whether the thing
 * was made: no answer, or an answer whose reason reads as a failure or as dux
 * not answering (at capacity among them). */
function createLeftUnknown(e: unknown): boolean {
  if (!(e instanceof ReplyError) || e.unsure) return mayHaveBeenMade(e)
  return readsAs(e, "failed") || readsAs(e, "no-answer")
}

/** True when the reason dux named reads as `kind`. */
function readsAs(e: ReplyError, kind: FailureKind): boolean {
  if (e.reason === null || !Object.hasOwn(REASON_KINDS, e.reason)) return false
  return REASON_KINDS[e.reason as keyof typeof REASON_KINDS] === kind
}

/** A plain-text answer set as a sentence: a capital and a full stop. Null for
 * a body that is a proxy's HTML page or a dump rather than a sentence. */
function plainSentence(said: string | Prose | null): string | null {
  if (typeof said !== "string") return null
  const text = said.trim()
  if (text === "" || notASentence(text)) return null
  const sentence = text.charAt(0).toUpperCase() + text.slice(1)
  return /[.!?]$/.test(sentence) ? sentence : `${sentence}.`
}

/** Raises what a create came to as a notice, under `id` when it replaces one;
 * false when the answer names no notice. */
function raiseCreateAnswer(answer: ConfirmAnswer, id?: string): boolean {
  const raise = (tone: typeof notifyError, message: Notice) => {
    if (id === undefined) tone(message)
    else tone(message, { id })
    return true
  }
  if (answer.kind === "went" && answer.made !== undefined) return raise(notifySuccess, answer.made)
  if (answer.kind === "gone" && answer.message !== null) return raise(notifyWarning, answer.message)
  if (answer.kind === "attached") return raise(notifyWarning, answer.message)
  if (answer.kind === "refused" && answer.notice === "warning") return raise(notifyWarning, answer.message)
  if (answer.kind === "refused" && answer.notice === "error") return raise(notifyError, answer.message)
  return false
}

export function closeExistingBranch(): void {
  setState({ existingBranchTarget: null })
}

/** Optimistically sets `config.ui.agent_sort` and persists it; rolls back on error. */
export function setAgentSort(sort: FlatSortKey): void {
  setState({ agentSort: sort })
  configApi.setAgentSort(sort).then(tellUnrecorded, (e) => {
    tellingFailedRecord(e)
    setState({ agentSort: null })
    notifyError(
      errorText(e, "Could not change the agent sort."),
    )
  })
}

/** Effective agent sort mode: optimistic override, else persisted config, else `"active"`. */
export function agentSortValue(s: DuxState): FlatSortKey {
  return s.agentSort ?? s.bootstrap?.agent_sort ?? "active"
}

export function setAgentSearch(query: string): void {
  setState({ agentSearch: query })
}

/** True when the initial workspace read failed and no workspace snapshot has arrived yet. */
export function isWorkspaceUnreachable(
  s: Pick<DuxState, "spine"> & { workspaceError?: DuxState["workspaceError"] },
): boolean {
  return s.spine === null && (s.workspaceError ?? null) !== null
}

/** Readable reason shown on creation controls that stay visible while dux cannot be reached. */
export const WORKSPACE_UNREACHABLE_REASON = "dux cannot be reached right now."

export function openNewLauncher(): void {
  if (isWorkspaceUnreachable(state)) return
  setState({ newLauncherOpen: true, newLauncherStep: "list" })
}

/** Opens the New dialog directly on the agent-picking step for creating a session terminal. */
export function openAgentTerminalPicker(): void {
  if (isWorkspaceUnreachable(state)) return
  setState({ newLauncherOpen: true, newLauncherStep: "pick-agent" })
}

export function closeNewLauncher(): void {
  setState({ newLauncherOpen: false })
}

export function openNewAgentPicker(
  intent: DuxState["newAgentPickerIntent"] = "new",
  onlyIds: string[] | null = null,
): void {
  if (isWorkspaceUnreachable(state)) return
  setState({
    newAgentPickerOpen: true,
    newAgentPickerIntent: intent,
    newAgentPickerOnlyIds: onlyIds,
    projectWorktreeCounts:
      intent === "from_worktree" ? null : state.projectWorktreeCounts,
  })
  if (intent === "from_worktree") loadProjectWorktreeCounts()
}

export function closeNewAgentPicker(): void {
  setState({ newAgentPickerOpen: false, newAgentPickerOnlyIds: null })
}

/** Dismisses the picker without selecting a project, clearing any stashed PR reference. */
export function dismissNewAgentPicker(): void {
  setState({
    newAgentPickerOpen: false,
    newAgentPickerOnlyIds: null,
    pendingPrReference: null,
  })
}

export function forkAgent(sessionId: string, name: string): Promise<ConfirmAnswer> {
  return createdChange(
    () => sessionsApi.create({ kind: "fork", session_id: sessionId, name }),
    agentMaking(name),
    "fork the agent",
    { session: agentNamed(sessionId) },
  )
}

/** Creates an agent from a PR reference and answers the dialog that asked for
 * it, as the other creates do; registers an `ask_id` so dux's question about a
 * review copy, which ends the create's record as failed, reopens the dialog in
 * place of telling that failure, whether it comes before or after the answer
 * whose record already failed. */
export function createAgentFromPr(
  projectId: string,
  pr: string,
  name: string,
  reviewCopyWarned: string | null = null,
): Promise<ConfirmAnswer> {
  const now = Date.now()
  for (const [id, old] of pendingPrSubmissions) {
    if (now - old.at > PENDING_PR_SUBMISSION_MS) pendingPrSubmissions.delete(id)
  }
  const askId = randomAskId()
  const noticeId = `pr-create:${askId}`
  const pending: PendingPrSubmission = {
    projectId,
    pr,
    name,
    at: now,
    sent: createFormHolds(),
    late: false,
    noticeId,
    asked: false,
  }
  pendingPrSubmissions.set(askId, pending)
  const making = agentMaking(name)
  const targets = { project: projectNamed(projectId) }
  const answer = (waited: Waited) =>
    sessionsApi
      .create({
        kind: "from_pr",
        project_id: projectId,
        pr,
        name,
        ask_id: askId,
        ...(reviewCopyWarned === null
          ? {}
          : { review_copy: true, review_copy_warned: reviewCopyWarned }),
      })
      .then(
        (taken): ConfirmAnswer => tookIt(taken, making, waited),
        (e: unknown): ConfirmAnswer => {
          const answered = createAnswer(e, making.thing, making.done, "create the agent", targets)
          // A record that failed may have failed on dux's question, which
          // tells it when it came first and may still come otherwise.
          if (!(e instanceof RecordFailedError)) pendingPrSubmissions.delete(askId)
          else if (pending.asked && answered.kind === "refused") return { ...answered, notice: null }
          return answered
        },
      )
  return outwaited(answer, makingUnanswered(making), noticeId, () => pending.asked).then((answered) => {
    if (answered.kind === "unanswered") pending.late = true
    return answered
  })
}

// `sent` is what the New agent form held when the create was sent; `late` is
// true once the app's wait for its answer passed; `noticeId` names the notice
// the app raises for the create after that wait; `asked` is true once dux's
// question about a review copy for it came.
interface PendingPrSubmission {
  projectId: string
  pr: string
  name: string
  at: number
  sent: readonly unknown[]
  late: boolean
  noticeId: string
  asked: boolean
}
const pendingPrSubmissions = new Map<string, PendingPrSubmission>()

// Uses `getRandomValues` because `crypto.randomUUID` is unavailable on plain-HTTP origins.
function randomAskId(): string {
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  return `pr-${Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")}`
}
const PENDING_PR_SUBMISSION_MS = 120_000
const askedKeys = new Set<string>()

function readReviewCopyAsk(
  ask: unknown,
): (Omit<ReviewCopyAsk, "agreed"> & { request: string }) | null {
  const parts = readReviewCopyParts(ask)
  const request = (ask as Record<string, unknown> | null)?.request
  if (!parts || typeof request !== "string") return null
  return { ...parts, request }
}

function readReviewCopyParts(
  ask: unknown,
): Omit<ReviewCopyAsk, "agreed"> | null {
  if (typeof ask !== "object" || ask === null) return null
  const { kind, warned, warning } = ask as Record<string, unknown>
  if (kind !== "review_copy" || typeof warned !== "string") return null
  const wellFormed =
    Array.isArray(warning) &&
    warning.length > 0 &&
    warning.every(
      (part) =>
        typeof part === "string" ||
        (typeof part === "object" &&
          part !== null &&
          typeof (part as ProseName).name === "string" &&
          typeof (part as ProseName).quoted === "boolean"),
    )
  if (!wellFormed) return null
  return { warned, warning: warning as Prose }
}

// Reopens the PR or clone dialog when a pending PR clone fails needing review-copy consent.
function askReviewCopyForPrClone(event: EventsServerMessage): void {
  const parts = readReviewCopyParts(event.ask)
  const ask = event.ask as Record<string, unknown> | undefined
  const target = ask?.pull_request as
    | { host?: unknown; owner_repo?: unknown; number?: unknown }
    | undefined
  if (!parts || !target) return
  const found = [...pendingPrClones].find(
    ([, entry]) =>
      entry.snapshot.offer.host.toLowerCase() === String(target.host).toLowerCase() &&
      entry.snapshot.offer.owner_repo.toLowerCase() === String(target.owner_repo).toLowerCase() &&
      entry.snapshot.offer.number === target.number,
  )
  if (!found) return
  const [id, { snapshot }] = found
  pendingPrClones.delete(id)
  if (state.createAgentTarget !== null || state.cloneProject !== null) return
  if (typeof ask?.project_id === "string") {
    setState({
      createAgentTarget: { kind: "pr", projectId: ask.project_id },
      createAgentDraft: snapshot.name,
      createAgentRandomize: false,
      createAgentGeneratedName: null,
      createAgentNamePending: false,
      createAgentPrInput: snapshot.reference,
      createAgentPrResolving: false,
      createAgentPrError: null,
      createAgentPrRequestId: null,
      createAgentReviewCopy: { ...parts, agreed: false },
    })
    return
  }
  // Wire format for pre-create review-copy warnings is "reason:copy_branch".
  const split = parts.warned.indexOf(":")
  if (split < 0) return
  openCloneProject({
    reference: snapshot.reference,
    repository: snapshot.repository,
    incompleteSummary: snapshot.incompleteSummary,
    hasProjects: snapshot.hasProjects,
    name: snapshot.name,
    offer: snapshot.offer,
    reopened: {
      path: snapshot.path,
      folder: snapshot.folder,
      asked: {
        state: "needed",
        reason: parts.warned.slice(0, split),
        branch: snapshot.offer.head_branch,
        copy_branch: parts.warned.slice(split + 1),
        warning: parts.warning,
      },
    },
  })
}

function forgetFinishedPrClone(event: EventsServerMessage): void {
  if (!event.key || event.tone === "busy") return
  for (const [id, entry] of pendingPrClones) {
    if (entry.opId === event.key && event.tone === "error") pendingPrClones.delete(id)
  }
}

/** Reopens the PR dialog on a review-copy refusal if this tab submitted
 * `asked.request` ("opened"), unless the app's wait for that create passed and
 * the New agent form is open on something the person changed or opened since:
 * then the question is dux's status notice to show ("notice"). Either way the
 * question takes the place of the app's own notice for that create. Null for
 * a status that is no such question. */
function askReviewCopy(event: EventsServerMessage): "opened" | "notice" | null {
  const asked = readReviewCopyAsk(event.ask)
  if (!asked) return null
  const pending = pendingPrSubmissions.get(asked.request)
  if (!pending || pending.asked) return null
  if (Date.now() - pending.at > PENDING_PR_SUBMISSION_MS) {
    pendingPrSubmissions.delete(asked.request)
    return null
  }
  pending.asked = true
  dismissNotification(pending.noticeId)
  if (pending.late && state.createAgentTarget !== null && !createFormStillHolds(pending.sent)) {
    return "notice"
  }
  if (event.key) rememberKey(askedKeys, event.key)
  dismissNotification(event.key ?? ANON_TOAST_ID)
  setState({
    createAgentTarget: { kind: "pr", projectId: pending.projectId },
    createAgentDraft: pending.name,
    createAgentRandomize: false,
    createAgentGeneratedName: null,
    createAgentNamePending: false,
    createAgentPrInput: pending.pr,
    createAgentPrResolving: false,
    createAgentSubmitting: false,
    createAgentRefusal: null,
    createAgentPrError: null,
    createAgentPrRequestId: null,
    createAgentReviewCopy: {
      warned: asked.warned,
      warning: asked.warning,
      agreed: false,
    },
  })
  return "opened"
}

export function setCreateAgentReviewCopyAgreed(agreed: boolean): void {
  const ask = state.createAgentReviewCopy
  if (ask) setState({ createAgentReviewCopy: { ...ask, agreed } })
}

/** True for a bare PR number (`123` / `#123`), the only shape rejected client-side (full grammar lives in `dux_core::pr_reference`). */
export function isBareNumberReference(raw: string): boolean {
  return /^#?\d+$/.test(raw.trim())
}

const BARE_NUMBER_REFUSAL =
  "A pull request number on its own does not say which repository it is in. Paste a link, type owner/repo#123, or choose an existing project below."

let prResolveGeneration = 0

// Resolves a PR reference to a project per submit (uncached because git remotes and project paths can change).
function submitPrReferenceFirst(reference: string, name: string): void {
  if (isBareNumberReference(reference)) {
    setState({ createAgentPrError: BARE_NUMBER_REFUSAL, createAgentPrResolving: false })
    return
  }
  const generation = ++prResolveGeneration
  setState({
    createAgentPrResolving: true,
    createAgentPrError: null,
    createAgentPrRequestId: generation,
  })
  sessionsApi
    .resolvePullRequest(reference)
    .then((resolved) => {
      if (state.createAgentPrRequestId !== generation) return
      setState({ createAgentPrResolving: false, createAgentPrRequestId: null })
      const repository = resolved.repository ?? reference
      if (resolved.projects.length === 1) {
        const projectId = resolved.projects[0].id
        armCreateFocus({ kind: "project", projectId })
        waitForFormCreate(() => createAgentFromPr(projectId, reference, name))
        return
      }
      if (resolved.projects.length === 0) {
        if (resolved.clone) {
          const typed = name.trim()
          const branch = resolved.clone.head_branch
          closeCreateAgent()
          openCloneProject({
            reference,
            repository,
            incompleteSummary: resolved.uninspected_summary,
            hasProjects: (state.spine?.projects.length ?? 0) > 0,
            name: typed !== "" ? typed : isValidAgentName(branch) ? branch : "",
            offer: resolved.clone,
          })
          return
        }
        const why = resolved.clone_unavailable
          ? prose` dux could not look the pull request up to offer a clone: ${resolved.clone_unavailable}`
          : []
        notifyError(
          resolved.uninspected_summary
            ? prose`No project dux could check is a checkout of ${chip(repository)}, and dux could not check every project (${resolved.uninspected_summary}). Choose a project that already has it, or add one from a directory on disk.${why}`
            : prose`No project in dux is a checkout of ${chip(repository)}. Choose a project that already has it, or add one from a directory on disk.${why}`,
        )
      } else {
        notifyInfo(
          prose`${resolved.projects.length} projects are checkouts of ${chip(repository)}. Choose which one this agent belongs in.`,
        )
      }
      setState({ pendingPrReference: reference })
      closeCreateAgent()
      openNewAgentPicker(
        "from_pr",
        resolved.projects.length > 0
          ? resolved.projects.map((p) => p.id)
          : null,
      )
    })
    .catch((e) => {
      if (state.createAgentPrRequestId !== generation) return
      setState({ createAgentPrResolving: false, createAgentPrRequestId: null })
      notifyError(
        errorNotice(e, "Could not work out which project that pull request is in."),
      )
    })
}

/** Dispatches create, fork, or from-PR submission for the open name dialog. */
export function submitNameDialog(name: string): void {
  const target = state.createAgentTarget
  if (!target) return
  if (target.kind === "new") {
    armCreateFocus({ kind: "project", projectId: target.projectId })
    submitNewAgent(target.projectId, name, state.createAgentCopyChanges)
    return
  } else if (target.kind === "fork") {
    // Skip arming focus if the fork source already vanished rather than arming an unscoped token.
    const forkSource = state.spine?.sessions.find(
      (s) => s.id === target.sessionId,
    )
    const projectId = forkSource
      ? workspaceProjectId(forkSource.workspace)
      : null
    if (projectId) armCreateFocus({ kind: "project", projectId })
    waitForFormCreate(() => forkAgent(target.sessionId, name))
  } else if (target.projectId === null) {
    // Keep dialog open until reference resolution picks a project or offers a clone.
    if (!state.createAgentPrResolving) submitPrReferenceFirst(state.createAgentPrInput.trim(), name)
  } else {
    const ask = state.createAgentReviewCopy
    if (ask && !ask.agreed) return
    armCreateFocus({ kind: "project", projectId: target.projectId })
    const projectId = target.projectId
    const reference = state.createAgentPrInput.trim()
    waitForFormCreate(() => createAgentFromPr(projectId, reference, name, ask ? ask.warned : null))
  }
}

/** Keeps the open New agent form loading until dux answers the create `send`
 * makes: it closes when dux took the create or its target is gone, and keeps
 * dux's sentence otherwise. An answer for a form the person left is raised as
 * a notice. */
function waitForFormCreate(send: () => Promise<ConfirmAnswer>): void {
  if (state.createAgentSubmitting) return
  const form = state.createAgentTarget
  const sent = createFormHolds()
  setState({ createAgentSubmitting: true, createAgentRefusal: null })
  // A fault in the app is no answer from dux: the form is freed and the fault
  // goes on to whoever reports it.
  const free: (fault: unknown) => never = (fault) => {
    if (state.createAgentTarget === form) setState({ createAgentSubmitting: false })
    throw fault
  }
  let sending: Promise<ConfirmAnswer>
  try {
    sending = send()
  } catch (fault) {
    free(fault)
  }
  void sending.then((answer) => {
    if (state.createAgentTarget !== form) {
      raiseCreateAnswer(answer)
      return
    }
    switch (answer.kind) {
      case "went":
        closeCreateAgent()
        return
      case "gone":
        raiseCreateAnswer(answer)
        closeCreateAgent()
        return
      case "attached":
      case "refused":
        setState({ createAgentSubmitting: false, createAgentRefusal: answer.message })
        return
      case "unanswered":
        setState({ createAgentSubmitting: false })
        closeFormOnLateTake(answer.later, sent)
        return
    }
  }, free)
}

/** Closes the New agent form once dux's late answer `later` is that it took the
 * create, while the form still holds what was `sent`, so a second press cannot
 * ask for the same agent again. */
function closeFormOnLateTake(later: Promise<ConfirmAnswer>, sent: readonly unknown[]): void {
  void later.then((late) => {
    if (late.kind === "went" && createFormStillHolds(sent)) closeCreateAgent()
  })
}

/** What the New agent form holds, as the person opened, chose and typed it. */
function createFormHolds(): readonly unknown[] {
  return [
    state.createAgentTarget,
    state.createAgentDraft,
    state.createAgentRandomize,
    state.createAgentCopyChanges,
    state.createAgentPrInput,
    state.createAgentReviewCopy?.agreed,
  ]
}

function createFormStillHolds(held: readonly unknown[]): boolean {
  const now = createFormHolds()
  return held.every((value, i) => value === now[i])
}

/** Optimistically reorders all agents (`orderedIds` must be a complete permutation); rolls back on error. */
export function reorderAgents(orderedIds: string[]): void {
  setState({ pendingAgentOrder: orderedIds })
  sessionsApi.reorderGlobal(orderedIds).catch((e) => {
    if (state.pendingAgentOrder === orderedIds) setState({ pendingAgentOrder: null })
    notifyError(errorNotice(e, "Could not reorder the agents."))
  })
}

/** Optimistically reorders all terminals (runtime-only complete permutation); resolves whether the server accepted it. */
export function reorderTerminals(orderedIds: string[]): Promise<boolean> {
  const rows = agentRowsReordered(shownTerminalOrder(), orderedIds)
  setState({ pendingTerminalOrder: orderedIds })
  const fail = (message: Notice) => {
    if (state.pendingTerminalOrder === orderedIds) setState({ pendingTerminalOrder: null })
    notifyError(message)
    return false
  }
  const send = () =>
    terminalsApi.reorder(orderedIds).then(
      () => true,
      (e) => fail(errorNotice(e, "Could not reorder the terminals.")),
    )
  // Wait for any in-flight take-over on affected rows before sending.
  const held = takeoverRefusalForRows(rows)
  if (held === null) return send()
  return held.then((refusal) => (refusal === null ? send() : fail(refusal)))
}

function shownTerminalOrder(): string[] {
  const all = (state.spine?.terminals ?? []).slice().sort((a, b) => a.sort_order - b.sort_order)
  const pending = state.pendingTerminalOrder
  return (pending ? reorderById(all, pending) : all).map((t) => t.id)
}

function agentRowsReordered(before: readonly string[], next: readonly string[]): string[] {
  const agentOf = new Map<string, string>()
  for (const t of state.spine?.terminals ?? []) {
    if (t.owner.kind === "session") agentOf.set(t.id, t.owner.session_id)
  }
  const agents = new Set(agentOf.values())
  return [...agents]
    .filter((agent) => {
      const of = (ids: readonly string[]) => ids.filter((id) => agentOf.get(id) === agent).join("\n")
      return of(before) !== of(next)
    })
    .map(agentRowKey)
}

/** Places project/standalone terminal rows after named agents (null = top), rolling back on error. */
export function placeTerminalsInList(placements: Record<string, string | null>): void {
  setState({
    pendingTerminalPlacement: { ...state.pendingTerminalPlacement, ...placements },
  })
  for (const [terminalId, afterAgent] of Object.entries(placements)) {
    terminalsApi.place(terminalId, afterAgent).catch((e) => {
      const current = state.pendingTerminalPlacement
      if (terminalId in current && current[terminalId] === afterAgent) {
        const rest = { ...current }
        delete rest[terminalId]
        setState({ pendingTerminalPlacement: rest })
      }
      notifyError(errorNotice(e, "Could not move the terminal in the list."))
    })
  }
}

/** Reorders one agent's dock terminals within the global terminal order without moving other rows. */
export function reorderDock(sessionId: string, dockOrder: string[]): void {
  const base = shownTerminalOrder()
  const mine = new Set(dockTerminalIds(sessionId))
  const next = dockOrder.filter((id) => mine.has(id))
  if (next.length !== mine.size) return
  let i = 0
  void reorderTerminals(base.map((id) => (mine.has(id) ? next[i++] : id)))
}

/** Performs a one-shot global agent reorder (persisted via `reorderAgents`, distinct from `setAgentSort`). */
export function sortAgents(by: SortKey): void {
  const sessions = state.spine?.sessions ?? []
  if (sessions.length < 2) return
  reorderAgents(sortedSessionIds(sessions, by))
}

/** Where a picked macro landed, used by the popover to decide post-close focus. */
export type MacroDestination = "compose" | "pty" | "none"

/** Runs a named macro on `target`'s pane (compose draft if open, else PTY socket); refuses unowned panes. */
export function runMacro(name: string, target: SelectedTarget): MacroDestination {
  const macro = (state.bootstrap?.macros ?? []).find((m) => m.name === name)
  if (!macro) return "none"
  const pane = paneMacroTargetFor(
    target.kind === "agent" ? target.tabId : target.terminalId,
  )
  if (pane === null) {
    notifyWarning(
      "The macro was not sent: this terminal is not open on this page. Open it, then pick the macro again.",
    )
    return "none"
  }
  if (pane.send === null) {
    notifyWarning(
      "The macro was not sent: this page is not driving this terminal. Take over to send macros.",
    )
    return "none"
  }
  if (pane.compose !== null) {
    pane.compose.insert(macro.text)
    return "compose"
  }
  if (!pane.send(macroPayloadBytes(macro.text))) {
    notifyWarning(
      "The macro was not sent: this terminal is reconnecting, and nothing was sent to it. Pick the macro again once it is back.",
    )
    return "none"
  }
  return "pty"
}

let macrosReturnFocus: (() => HTMLElement | null) | null = null

/** Opens the macro editor on set-aside edits if present, else a copy of the saved bootstrap list. */
export function openMacrosDialog(
  returnFocus: (() => HTMLElement | null) | null = null,
): void {
  const opener = lastPageControl()
  macrosReturnFocus =
    returnFocus ?? (() => (opener?.isConnected ? opener : null))
  const setAside = macrosSetAside
  if (setAside !== null) {
    reopenMacrosDialog(setAside)
    return
  }
  const bootstrap = state.bootstrap
  setState({
    macrosDialogOpen: true,
    macrosDraft: bootstrap
      ? savedMacrosEdit(bootstrap.macros, bootstrap.macros_version ?? null)
      : null,
    macrosConflict: null,
    macrosDraftEpoch: state.macrosDraftEpoch + 1,
    macrosEditSession: state.macrosEditSession + 1,
    macrosSaving: false,
    macrosRefusal: null,
  })
}

function reopenMacrosDialog(edit: MacrosEdit): void {
  macrosSetAside = null
  dismissNotification(MACROS_SET_ASIDE_ID)
  const current = state.bootstrap?.macros_version ?? null
  const behind = state.bootstrap !== null && current !== edit.version
  setState({
    macrosDialogOpen: true,
    macrosDraft: edit,
    macrosConflict: behind ? MACROS_EDIT_BEHIND : null,
    macrosDraftEpoch: state.macrosDraftEpoch + 1,
    macrosEditSession: state.macrosEditSession + 1,
    macrosSaving: false,
    macrosRefusal: null,
  })
}

// Dialog-specific wording because the dialog retains the user's edits.
const MACROS_SAVE_REFUSED =
  "The macro list changed after this dialog read it, so nothing was saved. Reload macros shows the list as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

const MACROS_EDIT_BEHIND =
  "The macros were changed elsewhere after these edits were made, so saving them would be refused. Reload to start again from the saved list, which drops these edits."

export function macrosDialogReturnFocus(): HTMLElement | null {
  return macrosReturnFocus?.() ?? null
}

export function closeMacrosDialog(): void {
  setState({
    macrosDialogOpen: false,
    macrosDraft: null,
    macrosConflict: null,
    macrosSaving: false,
    macrosRefusal: null,
  })
}

// Unsaved macro edits preserved when Back closes the dialog without confirming.
let macrosSetAside: MacrosEdit | null = null
const MACROS_SET_ASIDE_ID = "macros-set-aside"

export function setAsideMacrosDraft(edit: MacrosEdit, changes: number): void {
  macrosSetAside = edit
  closeMacrosDialog()
  const what = unsavedChangesLabel(changes)
  notifyInfo(
    `The Macros dialog closed with ${what}, and nothing was saved. Restore reopens it with them.`,
    {
      id: MACROS_SET_ASIDE_ID,
      sticky: true,
      action: { label: "Restore", onClick: restoreSetAsideMacros, opensDialog: true },
    },
  )
}

export function restoreSetAsideMacros(): void {
  if (macrosSetAside === null) {
    dismissNotification(MACROS_SET_ASIDE_ID)
    return
  }
  reopenMacrosDialog(macrosSetAside)
}

/** Discards refused macro edits and reseeds the dialog from the server's current bootstrap. */
export function reloadMacrosDraft(): Promise<void> {
  return refetchBootstrap()
    .then((b) =>
      setState({
        macrosDraft: savedMacrosEdit(b.macros, b.macros_version ?? null),
        macrosConflict: null,
        macrosDraftEpoch: state.macrosDraftEpoch + 1,
      }),
    )
    .catch(() => notifyError("Could not reload the macros. Try again in a moment."))
}

/** Dismisses the macro conflict notice while keeping the current edits in the dialog. */
export function dismissMacrosConflict(): void {
  setState({ macrosConflict: null })
}

const MACROS_LEFT_REFUSED =
  "The macro list changed after its dialog read it, so your edits were not saved. Open Macros to edit the list as it is now."

/** Persists the full macro list with optimistic version check, one save at a
 * time, while the dialog waits open: dux's answer closes it, or keeps it with
 * the conflict or the reason. The refusal of a save whose dialog was closed or
 * opened again meanwhile is a notice; that it saved, dux tells this browser
 * itself. */
export function saveMacros(edit: MacrosEdit): void {
  // Refuse before bootstrap loads so a full-list write cannot wipe server macros.
  if (state.bootstrap === null) {
    notifyError("Macros aren't loaded yet. Try again in a moment.")
    return
  }
  if (state.macrosSaving) return
  const session = state.macrosEditSession
  const waiting = () => state.macrosDialogOpen && state.macrosEditSession === session
  const macros: MacroView[] = edit.macros.map(({ name, text, surface }) => ({ name, text, surface }))
  setState({ macrosSaving: true, macrosConflict: null, macrosRefusal: null })
  configApi.updateMacros(macros, edit.version ?? undefined).then(
    (taken) => {
      if (waiting()) closeMacrosDialog()
      tellUnrecorded(taken)
    },
    (e) => {
      tellingFailedRecord(e)
      const stale = e instanceof SetChangedError
      const said = errorNotice(e, "Could not save the macros.")
      if (!waiting()) {
        if (stale) notifyWarning(MACROS_LEFT_REFUSED)
        else notifyError(said)
        return
      }
      setState(
        stale
          ? { macrosSaving: false, macrosConflict: MACROS_SAVE_REFUSED }
          : { macrosSaving: false, macrosRefusal: said },
      )
    },
  )
}

// --- Providers dialog ---

let providersReturnFocus: (() => HTMLElement | null) | null = null
let providersSetAside: ProvidersEdit | null = null
let providersReadEpoch = 0
let providersSaveEpoch = 0
// The saves whose dialog Close while saving closed: each answer is a notice.
const providersSavesLeft = new Set<number>()

const PROVIDERS_SET_ASIDE_ID = "providers-set-aside"

const PROVIDERS_SAVE_REFUSED =
  "The provider list changed after this dialog read it, so nothing was saved. Reload providers shows the list as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

const PROVIDERS_LEFT_REFUSED =
  "The provider list changed after its dialog read it, so your edits were not saved. Open Providers to edit the list as it is now."

const PROVIDERS_EDIT_BEHIND =
  "The providers were changed elsewhere after these edits were made, so saving them would be refused. Reload to start again from the saved list, which drops these edits."

function fetchProvidersIntoDialog(): void {
  const epoch = ++providersReadEpoch
  setState({
    providersDialogOpen: true,
    providersLoading: true,
    providersReloading: false,
    providersLoadError: null,
    providersSaving: false,
    providersDraft: null,
    providersConflict: null,
    providersDrivenRefusal: null,
    providersDraftEpoch: state.providersDraftEpoch + 1,
  })
  void providersApi
    .read()
    .then((snapshot) => {
      if (epoch !== providersReadEpoch || !state.providersDialogOpen) return
      setState({
        providersLoading: false,
        providersLoadError: null,
        providersDraft: savedProvidersEdit(snapshot),
        providersDraftEpoch: state.providersDraftEpoch + 1,
      })
    })
    .catch((e) => {
      if (epoch !== providersReadEpoch || !state.providersDialogOpen) return
      setState({
        providersLoading: false,
        providersLoadError:
          errorText(e, "Could not load the providers. Try again in a moment."),
      })
    })
}

function reopenProvidersDialog(edit: ProvidersEdit): void {
  providersSetAside = null
  dismissNotification(PROVIDERS_SET_ASIDE_ID)
  providersReadEpoch += 1
  const current = state.bootstrap?.providers_version ?? null
  const behind = current !== null && current !== edit.baseline.version
  setState({
    providersDialogOpen: true,
    providersLoading: false,
    providersReloading: false,
    providersLoadError: null,
    providersSaving: false,
    providersDraft: edit,
    providersConflict: behind ? PROVIDERS_EDIT_BEHIND : null,
    providersDrivenRefusal: null,
    providersDraftEpoch: state.providersDraftEpoch + 1,
  })
}

export function openProvidersDialog(
  returnFocus: (() => HTMLElement | null) | null = null,
): void {
  const opener = lastPageControl()
  providersReturnFocus = returnFocus ?? (() => (opener?.isConnected ? opener : null))
  const setAside = providersSetAside
  if (setAside !== null) {
    reopenProvidersDialog(setAside)
    return
  }
  fetchProvidersIntoDialog()
}

export function retryLoadProviders(): void {
  if (!state.providersDialogOpen) return
  fetchProvidersIntoDialog()
}

export function providersDialogReturnFocus(): HTMLElement | null {
  return providersReturnFocus?.() ?? null
}

export function closeProvidersDialog(): void {
  providersReadEpoch += 1
  providersSaveEpoch += 1
  setState({
    providersDialogOpen: false,
    providersLoading: false,
    providersReloading: false,
    providersLoadError: null,
    providersSaving: false,
    providersDraft: null,
    providersConflict: null,
    providersDrivenRefusal: null,
  })
}

/** Closes the Providers dialog while its save carries on; the save's answer
 * is then told in a notice. */
export function leaveProvidersWhileSaving(): void {
  if (!state.providersSaving) return
  providersSavesLeft.add(providersSaveEpoch)
  closeProvidersDialog()
}

export function setAsideProvidersDraft(edit: ProvidersEdit, changes: number): void {
  if (state.providersSaving || state.providersReloading) return
  providersSetAside = edit
  closeProvidersDialog()
  const what = unsavedChangesLabel(changes)
  notifyInfo(
    `The Providers dialog closed with ${what}, and nothing was saved. Restore reopens it with them.`,
    {
      id: PROVIDERS_SET_ASIDE_ID,
      sticky: true,
      action: { label: "Restore", onClick: restoreSetAsideProviders, opensDialog: true },
    },
  )
}

export function restoreSetAsideProviders(): void {
  if (providersSetAside === null) {
    dismissNotification(PROVIDERS_SET_ASIDE_ID)
    return
  }
  reopenProvidersDialog(providersSetAside)
}

export function reloadProvidersDraft(): Promise<void> {
  if (state.providersSaving || state.providersReloading) return Promise.resolve()
  const epoch = ++providersReadEpoch
  providersSaveEpoch += 1
  setState({ providersReloading: true })
  return providersApi
    .read()
    .then((snapshot) => {
      if (epoch !== providersReadEpoch || !state.providersDialogOpen) return
      setState({
        providersLoading: false,
        providersReloading: false,
        providersLoadError: null,
        providersDraft: savedProvidersEdit(snapshot),
        providersConflict: null,
        providersDrivenRefusal: null,
        providersDraftEpoch: state.providersDraftEpoch + 1,
      })
      void refetchBootstrap().catch(() => {})
    })
    .catch(() => {
      if (epoch !== providersReadEpoch || !state.providersDialogOpen) return
      setState({ providersReloading: false })
      notifyError("Could not reload the providers. Try again in a moment.")
    })
}

export function dismissProvidersConflict(): void {
  if (state.providersSaving || state.providersReloading) return
  setState({ providersConflict: null })
}

export function dismissProvidersDrivenRefusal(): void {
  if (state.providersSaving || state.providersReloading) return
  setState({ providersDrivenRefusal: null })
}

export async function saveProviders(edit: ProvidersEdit): Promise<void> {
  if (state.providersSaving || state.providersReloading) return
  providersReadEpoch += 1
  const saveEpoch = ++providersSaveEpoch
  setState({
    providersSaving: true,
    providersConflict: null,
    providersDrivenRefusal: null,
  })
  const left = () => providersSavesLeft.has(saveEpoch)
  try {
    const taken = await providersApi.save(buildSaveRequest(edit))
    if (taken.kind === "unrecorded") tellUnrecordedSaid(taken.said)
    if (saveEpoch !== providersSaveEpoch && !left()) return
    // dux's own status for the save, sent to this page, confirms it or, while
    // dux is still writing it, tells how it ends.
    if (!left()) closeProvidersDialog()
    void refetchBootstrap().catch(() => {})
  } catch (e) {
    tellingFailedRecord(e)
    // A save only partly applied is told once, whether the dialog is open or
    // closed; an open dialog reloads so it shows the list as dux holds it.
    if (e instanceof ReplyError && (e.reason === "half-saved" || e.kind === "partly-done")) {
      if (e.operation !== null) tellingOperation(e.operation)
      notifyWarning(errorNotice(e, "Could not save the providers."), { sticky: true })
      if (left()) return
      if (saveEpoch !== providersSaveEpoch) return
      setState({ providersSaving: false })
      await reloadProvidersDraft()
      return
    }
    if (left()) {
      if (e instanceof SetChangedError) notifyWarning(PROVIDERS_LEFT_REFUSED)
      else notifyError(errorNotice(e, "Could not save the providers."))
      return
    }
    if (saveEpoch !== providersSaveEpoch) return
    if (e instanceof SetChangedError) {
      setState({
        providersSaving: false,
        providersConflict: PROVIDERS_SAVE_REFUSED,
        providersDrivenRefusal: null,
      })
      return
    }
    if (isRowDriven(e)) {
      setState({
        providersSaving: false,
        providersDrivenRefusal: errorNotice(e, "Could not save the providers."),
        providersConflict: null,
      })
      return
    }
    setState({ providersSaving: false })
    notifyError(errorNotice(e, "Could not save the providers."))
  } finally {
    providersSavesLeft.delete(saveEpoch)
  }
}

// --- Theater mode ---

// Suspends theater while an overlay (editor or mobile changes) covers the pane without altering memory.
function theaterSuspendPatch(): { theater: boolean } {
  return { theater: false }
}

function theaterResumePatch(): { theater: boolean } {
  const theater =
    state.selectedTarget === null
      ? false
      : readTheaterMemory(theaterMemoryKey(state.selectedTarget))
  return { theater }
}

/** Local desktop layout captured on entering theater and restored on exit (excludes shared server config). */
export interface TheaterLayoutSnapshot {
  sidebarOpen: boolean
  sidebarWidth: string
  changesPanePercent: number
}

// Appends theater layout capture/restore based on the final `theater` value of the merged patch.
function withTheaterLayout(
  patch: Partial<DuxState> & { theater?: boolean },
): Partial<DuxState> {
  const next = patch.theater ?? state.theater
  return { ...patch, ...theaterLayoutPatch(next) }
}

function theaterLayoutPatch(next: boolean): Partial<DuxState> {
  if (next === state.theater) return {}
  if (next) {
    return {
      theaterLayout: {
        sidebarOpen: state.sidebarOpen,
        sidebarWidth: state.sidebarWidth,
        changesPanePercent: state.changesPanePercent,
      },
    }
  }
  const captured = state.theaterLayout
  if (!captured) return { theaterLayout: null }
  return {
    theaterLayout: null,
    sidebarOpen: captured.sidebarOpen,
    sidebarWidth: captured.sidebarWidth,
    changesPanePercent: captured.changesPanePercent,
  }
}

/** Enters theater mode for the focused pane and pushes a history entry. */
export function enterTheater(): void {
  if (!state.selectedTarget || state.theater) return
  writeTheaterMemory(theaterMemoryKey(state.selectedTarget), true)
  setState(withTheaterLayout({ theater: true }))
  syncUrl("push")
}

/** Exits theater mode and pushes a history entry. */
export function exitTheater(): void {
  if (!state.theater) return
  writeTheaterMemory(theaterMemoryKey(state.selectedTarget), false)
  setState(withTheaterLayout({ theater: false }))
  syncUrl("push")
}

export function toggleTheater(): void {
  if (state.theater) exitTheater()
  else enterTheater()
}

/** Clears theater memory and exits theater when the shown PTY loses input ownership. */
export function noteTheaterOwnershipLost(
  kind: "agent" | "terminal",
  id: string,
): void {
  const key = theaterRowKeyForPty(kind, id)
  if (key === null) return
  const shown = state.selectedTarget
  const shownPty = shown === null ? null : shown.kind === "agent" ? shown.tabId : shown.terminalId
  if (theaterMemoryKey(shown) === key && shownPty !== id) return
  clearTheaterMemory(key)
  if (!state.theater) return
  if (theaterMemoryKey(state.selectedTarget) !== key) return
  setState(withTheaterLayout({ theater: false }))
  syncUrl("replace")
}

function theaterRowKeyForPty(kind: "agent" | "terminal", id: string): string | null {
  const spine = state.spine
  if (kind === "agent") {
    const session = spine?.sessions.find((s) => s.id === id || s.tabs.some((t) => t.id === id))
    return session ? theaterRowKey({ kind: "agent", sessionId: session.id }) : null
  }
  const terminal = spine?.terminals.find((t) => t.id === id)
  if (!terminal) return null
  return theaterMemoryKey({ kind: "terminal", terminalId: id, owner: ownerRefFromWire(terminal.owner) })
}

/** Opens the mobile changes screen over the focused target and pushes a history entry. */
export function openChangesScreen(): void {
  if (!state.selectedTarget || state.mobileScreen === "changes") return
  setState(withTheaterLayout({ mobileScreen: "changes", ...theaterSuspendPatch() }))
  syncUrl()
}

/** Opens changed files (mobile changes screen on phones; exits theater and reveals the pane on desktop). */
export function openChangedFiles(): void {
  if (isMobileViewport()) {
    openChangesScreen()
    return
  }
  exitTheater()
  if (changesPaneEffectivelyHidden(state, isNarrowComputerLayout())) showChangesPane()
}

/** Navigates to the parent route (pushes normally; replaces when leaving a not-found screen). */
export function navigateUp(): void {
  const urlMode = state.routeNotFound ? ("replace" as const) : undefined
  // Exit standalone shell if no editor state remains.
  if (
    state.standaloneEditor &&
    state.editorTarget === null &&
    state.editorRoute === null
  ) {
    setState({ standaloneEditor: false })
    refreshAttentionChrome()
  }
  if (state.mobileScreen === "changes" && state.selectedTarget) {
    setState(
      withTheaterLayout({ mobileScreen: "terminal", ...theaterResumePatch() }),
    )
    syncUrl(urlMode)
    return
  }
  if (urlMode === "replace") fallBackTo(() => selectSessionRoute(null, urlMode))
  else selectSessionRoute(null)
}

// Drops drafts for targets no longer in the spine, preserving object identity when unchanged.
function pruneComposeDrafts(
  drafts: Record<string, string>,
  spine: Spine,
): Record<string, string> {
  const live = new Set<string>()
  for (const session of spine.sessions) {
    for (const tab of session.tabs) live.add(tab.id)
  }
  for (const terminal of spine.terminals) live.add(terminal.id)
  const keys = Object.keys(drafts)
  const kept = keys.filter((id) => live.has(id))
  if (kept.length === keys.length) return drafts
  const next: Record<string, string> = {}
  for (const id of kept) next[id] = drafts[id]
  return next
}

function pruneCommitDrafts(drafts: Record<string, string>, spine: Spine): Record<string, string> {
  const live = new Set(spine.sessions.map((s) => s.id))
  const keys = Object.keys(drafts)
  if (keys.every((id) => live.has(id))) return drafts
  const next: Record<string, string> = {}
  for (const id of keys) if (live.has(id)) next[id] = drafts[id]
  return next
}

export function setComposeDraft(targetId: string, text: string): void {
  if (composeDraft(state, targetId) === text) return
  const next = { ...state.composeDrafts }
  if (text === "") delete next[targetId]
  else next[targetId] = text
  setState({ composeDrafts: next })
}

/** Reads a target's compose draft live outside React render closures (used by macro insertion). */
export function peekComposeDraft(targetId: string): string {
  return composeDraft(state, targetId)
}

/// One target draft, or the empty string.
///
/// The map is read defensively because a great many component tests build their
/// `DuxState` as a deliberately partial fixture cast through `unknown`, and a
/// selector that assumes a field is present turns every one of them into a crash
/// the moment a new field is added. Production always has the map.
export function composeDraft(s: DuxState, targetId: string): string {
  return (s.composeDrafts as Record<string, string> | undefined)?.[targetId] ?? ""
}

export function reconnect(): void {
  // Reset events backoff and bump `terminalEpoch` so the focused TerminalPane remounts and reattaches.
  eventsSocket.connect()
  setState({ terminalEpoch: state.terminalEpoch + 1 })
}

/** Expands or collapses the desktop sidebar (inert in theater mode) and persists the cookie. */
export function setSidebarOpen(open: boolean): void {
  if (state.theater) return
  if (state.sidebarOpen === open) return
  setState({ sidebarOpen: open })
  persistSidebarOpen(open)
}

/** Updates the desktop sidebar width during a drag (inert in theater); persists on release. */
export function setSidebarWidth(width: string, persist = false): void {
  if (state.theater) return
  setState({ sidebarWidth: width })
  if (persist) {
    writeStoredText(SIDEBAR_WIDTH_KEY, width)
  }
}

/** Effective desktop Changes pane visibility (override, else bootstrap config, else true). */
export function changesPaneVisible(s: DuxState): boolean {
  return s.changesPaneOverride ?? s.bootstrap?.show_changes_pane ?? true
}

export function setChangesPanePercent(percent: number): void {
  const next = Math.min(100, Math.max(0, percent))
  if (state.changesPanePercent === next) return
  setState({ changesPanePercent: next })
}

/** Persists a released Changes pane split when within valid bounds (collapsed sizes are not saved). */
export function persistChangesPanePercent(percent: number): void {
  if (percent < CHANGES_PANE_MIN_PERCENT) return
  if (percent > CHANGES_PANE_MAX_PERCENT) return
  writeStoredPanePercent(DIVIDER_STORAGE_KEYS.changesPanePercent, percent)
}

/** Header right-hand spacer percentage matching the visible Changes pane (0 when hidden or in theater). */
export function changesSpacerPercent(s: DuxState, narrow = false): number {
  return changesPaneShown(s, narrow) ? s.changesPanePercent : 0
}

/** Whether the desktop layout renders the Changes pane (never in theater; page-local when narrow). */
export function changesPaneShown(s: DuxState, narrow: boolean): boolean {
  if (s.theater) return false
  return narrow ? s.changesPaneNarrowShown : changesPaneVisible(s)
}

export function resetNarrowChangesPane(): void {
  if (state.changesPaneNarrowShown) setState({ changesPaneNarrowShown: false })
}

/** Zero-percent collapse tolerance (float slop), matching `isExplorerCollapsed` in `lib/editorLayout.ts`. */
export const CHANGES_PANE_COLLAPSE_EPSILON = 1

/** True when a layout report transitions the Changes pane from open to collapsed (ignores initial report). */
export function isChangesPaneDragCollapse(
  percent: number,
  prevPercent: number | undefined,
): boolean {
  if (prevPercent === undefined) return false
  return (
    prevPercent >= CHANGES_PANE_COLLAPSE_EPSILON &&
    percent < CHANGES_PANE_COLLAPSE_EPSILON
  )
}

/** Drag-collapse latch action: arm mid-drag, commit, disarm if reopened, restore spurious zero, or none. */
export type ChangesPaneCollapseStep =
  | "none"
  | "arm"
  | "commit"
  | "disarm"
  | "restore"

/** Defers writing a drag-collapse until pointerup: unmounting mid-drag causes react-resizable-panels 4.11.2
 *  to re-register a dead separator on pointerup, and spurious zero reports from scroll gestures are restored. */
export function changesPaneCollapseStep(args: {
  percent: number
  prevPercent: number | undefined
  pointerDown: boolean
  armed: boolean
  reshowPending: boolean
  pointerMoved: boolean
  cancelled: boolean
  keyboardStep: boolean
}): ChangesPaneCollapseStep {
  if (args.reshowPending) return "none"
  if (isChangesPaneDragCollapse(args.percent, args.prevPercent)) {
    if (args.keyboardStep) return "commit"
    if (args.cancelled || !args.pointerMoved) return "restore"
    return args.pointerDown ? "arm" : "commit"
  }
  if (args.armed && args.percent >= CHANGES_PANE_COLLAPSE_EPSILON) {
    return "disarm"
  }
  return "none"
}

/** True when the Changes pane is hidden by preference or collapsed to zero width. */
export function changesPaneEffectivelyHidden(s: DuxState, narrow = false): boolean {
  if (narrow ? !s.changesPaneNarrowShown : !changesPaneVisible(s)) return true
  return s.changesPanePercent < CHANGES_PANE_COLLAPSE_EPSILON
}

/** Persists a drag-collapse as hidden (ignored in theater or if already hidden). */
export function collapseChangesPaneFromDrag(): void {
  if (state.theater) return
  if (isNarrowComputerLayout()) {
    resetNarrowChangesPane()
    return
  }
  if (!changesPaneVisible(state)) return
  setChangesPaneVisibility(false)
}

/** Shows the Changes pane, restoring the default width if it was collapsed to zero. */
export function showChangesPane(): void {
  if (state.changesPanePercent < CHANGES_PANE_COLLAPSE_EPSILON) {
    setChangesPanePercent(CHANGES_PANE_DEFAULT_PERCENT)
  }
  if (isNarrowComputerLayout()) {
    setState({ changesPaneNarrowShown: true })
    return
  }
  setChangesPaneVisibility(true)
}

/** Optimistically updates `config.ui.show_changes_pane` and rolls back on failure; resolves to what
 * dux took, or null when it took nothing. */
export function setChangesPaneVisibility(next: boolean): Promise<Taken | null> {
  setState({ changesPaneOverride: next })
  return configApi
    .setChangesPaneVisible(next)
    .then((taken) => {
      tellUnrecorded(taken)
      return taken
    })
    .catch((e) => {
      tellingFailedRecord(e)
      setState({ changesPaneOverride: null })
      notifyError(
        errorText(e, "Could not toggle the Changes pane."),
      )
      return null
    })
}

export function toggleChangesPane(): void {
  if (isNarrowComputerLayout()) {
    setState({ changesPaneNarrowShown: !state.changesPaneNarrowShown })
    return
  }
  setChangesPaneVisibility(!changesPaneVisible(state))
}

// --- Touch terminal-keys bar ---

/** Effective touch terminal-keys bar visibility (override, else bootstrap config, else true). */
export function mobileAccessoryBarVisible(s: DuxState): boolean {
  return (
    s.mobileAccessoryBarOverride ?? s.bootstrap?.mobile_accessory_bar ?? true
  )
}

/** Optimistically updates `ui.mobile_accessory_bar` via settings PATCH; rolls back on error. */
export function setAccessoryBarVisibility(next: boolean): Promise<boolean> {
  const prev = state.mobileAccessoryBarOverride
  setState({ mobileAccessoryBarOverride: next })
  // `quiet: true` suppresses the generic server toast because the bar visibly moving is confirmation.
  return configApi
    .patchSettings({ ui: { mobile_accessory_bar: next }, quiet: true })
    .then((taken) => {
      tellUnrecorded(taken)
      return true
    })
    .catch((e) => {
      tellingFailedRecord(e)
      // Roll back only if no newer tap replaced this optimistic value while in flight.
      if (state.mobileAccessoryBarOverride === next)
        setState({ mobileAccessoryBarOverride: prev })
      notifyError(
        errorText(e, "Could not save the terminal-keys bar preference."),
      )
      return false
    })
}

// --- Per-PTY input ownership ---

/** Records or retires (`"unknown"`) a mounted pane's live ownership verdict for `ptyId`. */
export function noteAgentPtyOwnership(
  ptyId: string,
  verdict: "mine" | "elsewhere" | "unknown",
): void {
  const current = state.ptyOwnership[ptyId]
  const next = verdict === "unknown" ? undefined : verdict
  if (current === next) return
  const map = { ...state.ptyOwnership }
  if (next === undefined) delete map[ptyId]
  else map[ptyId] = next
  setState({ ptyOwnership: map })
}

// Ref-counts sockets sharing a row's connection id so closing one sibling does not retire it.
const ownPtyConnHolders = new Map<string, Set<unknown>>()

/** Registers or retires one of this page's PTY-socket connection ids (ref-counted by `holder`). */
export function noteOwnPtyConnection(
  connId: string,
  live: boolean,
  holder: unknown = connId,
): void {
  const holders = ownPtyConnHolders.get(connId) ?? new Set<unknown>()
  if (live) holders.add(holder)
  else holders.delete(holder)
  if (holders.size > 0) ownPtyConnHolders.set(connId, holders)
  else ownPtyConnHolders.delete(connId)
  const held = holders.size > 0
  if (Boolean(state.ownPtyConnIds[connId]) === held) return
  const next = { ...state.ownPtyConnIds }
  if (held) next[connId] = true
  else delete next[connId]
  setState({ ownPtyConnIds: next })
}

// True while any of the agent's PTYs is input-owned by another connection.
// The spine's half of `useAgentActiveElsewhere`, read when no pane of the
// agent's row has heard the server.
//
// Per tab, freshest first: a mounted pane's `ptyOwnership` verdict, then the
// spine's `AgentTabView.input_owner` compared against this client's own ids,
// which is what gates an agent no pane on this device is attached to. The
// agent's own terminals answer from the spine too, since a device drives the
// whole row: a stopped agent's tabs have no pty, and its row's owner is named
// on its terminals alone.
// The optional chains are deliberate: unit-test states are partial mocks.
export function sessionActiveElsewhere(
  s: DuxState,
  session: SessionView,
): boolean {
  // Belt-and-braces for states whose `tabs` is absent (partial test mocks, an
  // older server): the session-slot tab's id IS the session id, so when tabs
  // are present the loop below covers this entry too, with the full local
  // -then-server precedence. Do not "optimize" the loop to skip the slot tab.
  if (s.ptyOwnership?.[session.id] === "elsewhere") return true
  const ownedElsewhere = (owner: string | undefined) =>
    Boolean(owner) && !s.ownPtyConnIds?.[owner as string]
  const tabs = session.tabs ?? []
  const byTab = tabs.some((t) => {
    const local = s.ptyOwnership?.[t.id]
    if (local === "elsewhere") return true
    if (local === "mine") return false
    return ownedElsewhere(t.input_owner)
  })
  if (byTab) return true
  // A tab driven by this page overrides a lagging spine for its dock terminals.
  if (tabs.some((t) => s.ptyOwnership?.[t.id] === "mine")) return false
  return terminalsForOwner(s.spine?.terminals ?? [], { kind: "session", sessionId: session.id }).some(
    (t) => ownedElsewhere(t.input_owner),
  )
}

/** True when another device drives a terminal's row (prefers mounted pane verdict over spine). */
export function terminalActiveElsewhere(s: DuxState, terminalId: string): boolean {
  const tabs = rowTabsOf(s, terminalId)
  const ids = tabs.length === 0 ? [terminalId] : tabs.map((t) => t.id)
  if (ids.some((id) => s.ptyOwnership?.[id] === "elsewhere")) return true
  if (ids.some((id) => s.ptyOwnership?.[id] === "mine")) return false
  return [...tabs, ...rowClosingOf(s, terminalId)].some(
    (t) => t.input_owner !== undefined && t.input_owner !== "" && !s.ownPtyConnIds?.[t.input_owner],
  )
}

function rowTabsOf(s: DuxState, terminalId: string): readonly TerminalView[] {
  const terminals = s.spine?.terminals ?? []
  const terminal = terminals.find((t) => t.id === terminalId)
  if (terminal?.row !== undefined) return terminalRowTabs(terminals, terminal.row.id)
  return terminal === undefined ? [] : [terminal]
}

/** The closing tabs of `terminalId`'s row, `terminalId` itself when it is
 * closing; each says who drives the row, which a row whose every tab is
 * closing has no open tab to say. */
function rowClosingOf(s: DuxState, terminalId: string): readonly ClosingTerminalView[] {
  const closing = closingTerminalsOf(s.spine)
  const rowId =
    s.spine?.terminals.find((t) => t.id === terminalId)?.row?.id ??
    closing.find((c) => c.id === terminalId)?.row?.id
  if (rowId !== undefined) return rowClosingTerminals(closing, rowId)
  return closing.filter((c) => c.id === terminalId)
}

/** Returns why this page cannot mutate `part`'s row, or null when allowed (prefers mounted pane state). */
export function partChangeBlock(
  s: DuxState,
  part: { sessionId: string } | { terminalId: string },
): RowBlock | null {
  if ("sessionId" in part) {
    const answer = rowBlockFor(agentRowKey(part.sessionId))
    if (answer !== undefined) return answer
    const session = s.spine?.sessions.find((x) => x.id === part.sessionId)
    return session !== undefined && sessionActiveElsewhere(s, session) ? "other" : null
  }
  const row = terminalRowKeyOf(part.terminalId)
  const answer = rowBlockFor(row)
  if (answer !== undefined) return answer
  return terminalActiveElsewhere(s, part.terminalId) ? "other" : null
}

/** Returns the display label of the device driving `part`'s row, or null if unknown. */
export function rowDriverLabel(
  s: DuxState,
  part: { sessionId: string } | { terminalId: string },
): string | null {
  const terminals = s.spine?.terminals ?? []
  const named = (owners: readonly { input_owner?: string; input_owner_device?: string }[]) =>
    deviceLabel(
      owners.find(
        (o) =>
          o.input_owner !== undefined &&
          o.input_owner !== "" &&
          !s.ownPtyConnIds?.[o.input_owner],
      )?.input_owner_device,
    )
  if ("sessionId" in part) {
    return (
      rowDriverDevice(agentRowKey(part.sessionId)) ??
      named([
        ...((s.spine?.sessions ?? []).find((x) => x.id === part.sessionId)?.tabs ?? []),
        ...terminalsForOwner(terminals, { kind: "session", sessionId: part.sessionId }),
      ])
    )
  }
  const row = terminalRowKeyOf(part.terminalId)
  return (
    rowDriverDevice(row) ??
    named([...rowTabsOf(s, part.terminalId), ...rowClosingOf(s, part.terminalId)])
  )
}

export function openTaskManager(): void {
  setState({ taskManagerOpen: true })
}

export function closeTaskManager(): void {
  setState({ taskManagerOpen: false, stopAllOpen: false })
}

export function openStopAll(): void {
  setState({ stopAllOpen: true })
}

export function closeStopAll(): void {
  setState({ stopAllOpen: false })
}

/** Row skipped by "Force stop everything" because this page may not mutate it. */
export interface LeftRunning {
  kind: "agent" | "terminal"
  id: string
  name: string
  /** Count of the agent's own running terminals left with it. */
  terminals: number
  /** True when the agent itself is not running and only its terminals were left. */
  terminalsOnly?: boolean
  /** True when `name` is a terminal's id, because nothing names it any more. */
  nameIsId?: boolean
  device: string | null
  block: RowBlock
  /** Server refusal, with its names as chips when the server sent them, overriding
   * `block` and `device` when present. */
  said?: string | Prose
}

/** Partitions running agents and terminals into those this page can stop vs those left running. */
export function stopAllPlan(s: DuxState): {
  agents: string[]
  terminals: string[]
  left: LeftRunning[]
} {
  const sessions = s.spine?.sessions ?? []
  const terminals = s.spine?.terminals ?? []
  const blockedAgents = new Map<string, RowBlock>()
  for (const session of sessions) {
    const block = partChangeBlock(s, { sessionId: session.id })
    if (block !== null) blockedAgents.set(session.id, block)
  }
  const left: LeftRunning[] = []
  const agents: string[] = []
  for (const session of sessions) {
    const own = terminalsForOwner(terminals, { kind: "session", sessionId: session.id }).length
    const block = blockedAgents.get(session.id)
    if (block === undefined) {
      if (session.status === "active") agents.push(session.id)
    } else if (session.status === "active" || own > 0) {
      left.push({
        kind: "agent",
        id: session.id,
        name: sessionLabel(session),
        terminals: own,
        terminalsOnly: session.status !== "active",
        device: block === "other" ? rowDriverLabel(s, { sessionId: session.id }) : null,
        block,
      })
    }
  }
  const stopped: string[] = []
  const rowsLeft = new Set<string>()
  for (const t of terminals) {
    if (t.owner.kind === "session") {
      if (!blockedAgents.has(t.owner.session_id)) stopped.push(t.id)
      continue
    }
    const block = partChangeBlock(s, { terminalId: t.id })
    if (block === null) {
      stopped.push(t.id)
    } else if (t.row === undefined || !rowsLeft.has(t.row.id)) {
      if (t.row !== undefined) rowsLeft.add(t.row.id)
      left.push({
        kind: "terminal",
        id: t.id,
        name: terminalRowName(terminals, t),
        terminals: 0,
        device: block === "other" ? rowDriverLabel(s, { terminalId: t.id }) : null,
        block,
      })
    }
  }
  return { agents, terminals: stopped, left }
}

/** The name a terminal that is not in the live list is left running under: its label
 * while it is closing, else its id, which says nothing of what it is. */
export function goneTerminalName(
  spine: Parameters<typeof closingTerminalOf>[0],
  id: string,
): { name: string; nameIsId?: true } {
  const label = closingTerminalOf(spine, id)?.label
  return label === undefined ? { name: id, nameIsId: true } : { name: label }
}

function terminalRowName(terminals: readonly TerminalView[], terminal: TerminalView): string {
  if (terminal.row === undefined) return terminal.label
  return terminalRowTabs(terminals, terminal.row.id)[0]?.label ?? terminal.label
}

/** Formats `LeftRunning` entries into one prose sentence per refusal reason. */
export function leftRunningProse(left: readonly LeftRunning[]): Prose {
  const byBlock = new Map<RowBlock, LeftRunning[]>()
  const bySaid = new Map<string, { said: string | Prose; parts: LeftRunning[] }>()
  const out: ProseSegment[] = []
  for (const part of left) {
    if (part.said === undefined) {
      byBlock.set(part.block, [...(byBlock.get(part.block) ?? []), part])
    } else {
      const key = typeof part.said === "string" ? part.said : proseText(part.said)
      const group: { said: string | Prose; parts: LeftRunning[] } = bySaid.get(key) ?? {
        said: part.said,
        parts: [],
      }
      group.parts.push(part)
      bySaid.set(key, group)
    }
  }
  for (const { said, parts } of bySaid.values()) {
    if (out.length > 0) out.push(" ")
    out.push("Left running: ")
    parts.forEach((part, index) => {
      if (index > 0) out.push(index === parts.length - 1 ? " and " : ", ")
      out.push(...leftPartProse(part))
    })
    out.push(parts.length === 1 ? ". " : ". Each was refused with the same answer: ")
    out.push(...(typeof said === "string" ? [said] : said))
  }
  for (const [block, parts] of byBlock) {
    if (out.length > 0) out.push(" ")
    const one = parts.length === 1
    out.push(leftRunningLead(block, one))
    parts.forEach((part, index) => {
      if (index > 0) out.push(index === parts.length - 1 ? " and " : ", ")
      out.push(...leftPartProse(part))
      if (part.device !== null) out.push(" (driven from ", chip(part.device), ")")
    })
    out.push(leftRunningTail(block, one))
  }
  return out
}

/** Returns why "Force stop everything" would stop nothing from this device, or null if it stops at least one row. */
export function stopAllNothingReason(plan: ReturnType<typeof stopAllPlan>): string | null {
  if (plan.agents.length + plan.terminals.length > 0) return null
  if (plan.left.length === 0) return "Nothing is running that this would stop."
  return `Nothing running can be stopped from this device. ${proseText(leftRunningProse(plan.left))}`
}

function leftPartProse(part: LeftRunning): ProseSegment[] {
  if (part.terminalsOnly === true) {
    return [`${formatRegularCount(part.terminals, "terminal")} of agent `, chip(part.name)]
  }
  // A terminal's name says it is a terminal, its id does not; an agent's name
  // does not.
  const lead = part.kind === "terminal" && part.nameIsId !== true ? [] : [`${part.kind} `]
  if (part.terminals === 0) return [...lead, chip(part.name)]
  return [
    ...lead,
    chip(part.name),
    ` with its ${formatRegularCount(part.terminals, "terminal")}`,
  ]
}

function leftRunningLead(block: RowBlock, one: boolean): string {
  const them = one ? "it" : "them"
  switch (block) {
    case "other":
      return `Left running, because another device drives ${them}: `
    case "nobody":
      return `Left running, because nobody drives ${them}, this device included: `
    case "reconnecting":
      return `Left running, because this device is reconnecting to ${them}: `
    case "pending":
      return `Left running, because this device is still connecting to ${them}: `
    default:
      return assertNever(block)
  }
}

function leftRunningTail(block: RowBlock, one: boolean): string {
  switch (block) {
    case "other":
    case "nobody":
      return one
        ? ". Take it over on this device first to stop it."
        : ". Take them over on this device first to stop them."
    case "reconnecting":
    case "pending":
      return one
        ? ". It can be stopped once this device hears who drives it."
        : ". They can be stopped once this device hears who drives them."
    default:
      return assertNever(block)
  }
}

function leftRunningNotice(
  stopped: { agents: number; terminals: number },
  left: readonly LeftRunning[],
): Prose {
  const counts = [
    ...(stopped.agents > 0 ? [formatRegularCount(stopped.agents, "agent")] : []),
    ...(stopped.terminals > 0 ? [formatRegularCount(stopped.terminals, "terminal")] : []),
  ]
  return [
    counts.length === 0 ? "Nothing was stopped. " : `Stopped ${counts.join(" and ")}. `,
    ...leftRunningProse(left),
  ]
}

/** Force-stops every stoppable running agent and terminal; `only` retries prior attached-blocker refusals. */
export async function stopAllRunning(
  only: StopAllRefusal | null = null,
  accepted: readonly string[] | null = null,
): Promise<StopAllRefusal | null> {
  const plan = only === null ? stopAllPlan(state) : null
  const agents = only?.agents ?? plan?.agents ?? []
  const terminals = only?.terminals ?? plan?.terminals ?? []
  // Group by agents-list row so the first row-driven refusal short-circuits the rest of that row.
  type StopRow = { agent: string | null; session: string | null; terminals: string[] }
  const rows = new Map<string, StopRow>()
  for (const id of agents) rows.set(agentRowKey(id), { agent: id, session: id, terminals: [] })
  for (const id of terminals) {
    const owner = findTerminalOwner(id)
    const session = owner?.kind === "session" ? owner.sessionId : null
    const key = session !== null ? agentRowKey(session) : terminalRowKeyOf(id)
    const row = rows.get(key) ?? { agent: null, session, terminals: [] }
    row.terminals.push(id)
    rows.set(key, row)
  }
  const refusedAgents: string[] = []
  const refusedTerminals: string[] = []
  const blockers = new Map<string, AttachedBlocker>()
  const left: LeftRunning[] = [...(plan?.left ?? [])]
  const stopped = { agents: 0, terminals: 0 }
  const stop = async (
    kind: "agents" | "terminals",
    request: Promise<unknown>,
    fallback: string,
  ): Promise<"stopped" | "failed" | "attached" | { said: string | Prose }> => {
    try {
      await request
      stopped[kind] += 1
      return "stopped"
    } catch (e) {
      if (e instanceof AttachedError) {
        for (const blocker of e.blockers) blockers.set(blocker.key, blocker)
        return "attached"
      }
      if (isRowDriven(e)) return { said: e instanceof ReplyError ? (spoken(e.said) ?? e.message) : e.message }
      tellingFailedRecord(e)
      notifyError(errorNotice(e, fallback))
      return "failed"
    }
  }
  const refusedRow = (row: StopRow, from: number, terminalsOnly: boolean, said: string | Prose) => {
    const session =
      row.session === null ? undefined : state.spine?.sessions.find((s) => s.id === row.session)
    const rest = row.terminals.slice(from)
    if (session !== undefined) {
      left.push({
        kind: "agent",
        id: session.id,
        name: sessionLabel(session),
        terminals: rest.length,
        terminalsOnly,
        device: null,
        block: "other",
        said,
      })
      return
    }
    const terminals = state.spine?.terminals ?? []
    const id = rest[0]
    const t = terminals.find((x) => x.id === id)
    left.push({
      kind: "terminal",
      id,
      ...(t === undefined
        ? goneTerminalName(state.spine, id)
        : { name: terminalRowName(terminals, t) }),
      terminals: 0,
      device: null,
      block: "other",
      said,
    })
  }
  await Promise.all(
    [...rows.values()].map(async (row) => {
      let terminalsOnly = row.agent === null
      if (row.agent !== null) {
        const answer = await stop(
          "agents",
          sessionsApi.kill(row.agent, true, accepted).then(tellAccepted),
          "Could not stop the agent. Try again from the Task Manager.",
        )
        if (answer === "attached") refusedAgents.push(row.agent)
        if (typeof answer === "object") {
          refusedRow(row, 0, false, answer.said)
          return
        }
        terminalsOnly = answer === "stopped"
      }
      for (const [index, id] of row.terminals.entries()) {
        const owner = findTerminalOwner(id)
        if (owner === undefined) continue
        const answer = await stop(
          "terminals",
          terminalDeleteRequest(owner, id, accepted).then(tellAccepted),
          "Could not close the terminal. Try again from the Task Manager.",
        )
        if (answer === "attached") refusedTerminals.push(id)
        if (typeof answer === "object") {
          refusedRow(row, index, terminalsOnly, answer.said)
          return
        }
      }
    }),
  )
  if (left.length > 0) notifyWarning(leftRunningNotice(stopped, left))
  if (refusedAgents.length === 0 && refusedTerminals.length === 0) return null
  return {
    agents: refusedAgents,
    terminals: refusedTerminals,
    blockers: [...blockers.values()],
  }
}

/** Targets that `stopAllRunning` could not stop because another device is attached. */
export interface StopAllRefusal {
  agents: string[]
  terminals: string[]
  blockers: AttachedBlocker[]
}

/** Opens Preferences on `topic` (or the first topic with set-aside edits if null). */
export function openCustomizeWebapp(topic: SettingTopic | null = null): void {
  const draft = preferencesSetAside
  preferencesSetAside = null
  if (draft !== null) dismissNotification(PREFERENCES_SET_ASIDE_ID)
  setState({
    customizeWebappOpen: true,
    customizeWebappTopic: topic ?? (draft === null ? null : draftTopic(draft)),
    customizeWebappDraft: draft,
    customizeWebappEpoch: state.customizeWebappEpoch + 1,
  })
}

export function closeCustomizeWebapp(): void {
  setState({ customizeWebappOpen: false, customizeWebappDraft: null })
}

/** Unsaved Preferences edits alongside the saved baseline values they were edited over. */
export interface PreferencesDraft {
  values: Record<string, SettingValue>
  saved: Record<string, SettingValue>
}

// Unsaved Preferences edits preserved when Back closes the dialog without confirming.
let preferencesSetAside: PreferencesDraft | null = null
const PREFERENCES_SET_ASIDE_ID = "preferences-set-aside"

function draftTopic(draft: PreferencesDraft): SettingTopic | null {
  const edited = allSettingDescriptors().filter((d) => d.key in draft.values)
  return SETTING_TOPICS.find((t) => edited.some((d) => d.topic === t.id))?.id ?? null
}

/** Closes Preferences while keeping `draft` for the next open (passwords are always dropped). */
export function setAsidePreferencesDraft(
  draft: PreferencesDraft,
  changes: number,
  passwordDropped: boolean,
): void {
  closeCustomizeWebapp()
  const password = passwordDropped
    ? " The password fields were cleared; they are never kept."
    : ""
  if (Object.keys(draft.values).length === 0) {
    notifyInfo(`Preferences closed without saving.${password}`)
    return
  }
  preferencesSetAside = draft
  const what = unsavedChangesLabel(changes)
  notifyInfo(
    `Preferences closed with ${what}, and nothing was saved. Restore reopens it with them.${password}`,
    {
      id: PREFERENCES_SET_ASIDE_ID,
      sticky: true,
      action: {
        label: "Restore",
        onClick: () => openCustomizeWebapp(),
        opensDialog: true,
      },
    },
  )
}

// --- First-load screens ---

function offerAutomaticFirstLoad(pending: PendingFirstLoad | null): void {
  if (pending === null) {
    // Close an automatic launch screen settled by another tab; leave on-demand opens alone.
    if (state.firstLoad?.automatic) setState({ firstLoad: null })
    return
  }
  if (state.firstLoadDismissed) return
  if (state.firstLoad !== null) return
  setState({
    firstLoad: {
      screen: pending.screen,
      automatic: true,
      notes: pending.notes ?? null,
      loading: false,
      error: null,
    },
  })
}

export function openWelcomeScreen(): void {
  setState({
    firstLoad: {
      screen: "welcome",
      automatic: false,
      notes: null,
      loading: false,
      error: null,
    },
  })
}

const RELEASE_NOTES_STATUS_KEY = "release-notes-fetch"

interface ReleaseNotesRead {
  settled: boolean
  finalSeen: boolean
}

// Tracks this tab's release-notes reads so HTTP and websocket can settle in either order without double-notifying.
const releaseNotesReads: ReleaseNotesRead[] = []

function removeReleaseNotesRead(read: ReleaseNotesRead): void {
  const index = releaseNotesReads.indexOf(read)
  if (index !== -1) releaseNotesReads.splice(index, 1)
}

function serverEmitsReleaseNotesStatus(error: unknown): boolean {
  return (
    error instanceof ReplyError &&
    error.kind !== null &&
    !isUnansweredReason(error.reason) &&
    error.reason !== "not-sent" &&
    error.reason !== "no-answer"
  )
}

function suppressReleaseNotesStatus(event: EventsServerMessage): boolean {
  if (event.key !== RELEASE_NOTES_STATUS_KEY || releaseNotesReads.length === 0) return false
  if (event.tone === "busy") return true
  const awaiting = releaseNotesReads.find((read) => !read.finalSeen)
  if (awaiting === undefined) return false
  if (awaiting.settled) removeReleaseNotesRead(awaiting)
  else awaiting.finalSeen = true
  return true
}

let releaseNotesSeq = 0

/** Opens the What's new dialog on demand and fetches release notes (ignores `ui.disable_release_notes`). */
export function openReleaseNotes(): void {
  const seq = ++releaseNotesSeq
  const read: ReleaseNotesRead = { settled: false, finalSeen: false }
  if (releaseNotesReads.length >= 20) releaseNotesReads.shift()
  releaseNotesReads.push(read)
  dismissNotification(RELEASE_NOTES_STATUS_KEY)
  setState({
    firstLoad: {
      screen: "whats_new",
      automatic: false,
      notes: null,
      loading: true,
      error: null,
      errorKind: null,
    },
  })
  firstLoadApi
    .fetchReleaseNotes()
    .then((notes) => {
      read.settled = true
      removeReleaseNotesRead(read)
      if (seq !== releaseNotesSeq) return
      if (state.firstLoad === null) return
      if (state.firstLoad.screen !== "whats_new") return
      setState({
        firstLoad: {
          ...state.firstLoad,
          notes,
          loading: false,
          error: null,
          errorKind: null,
        },
      })
    })
    .catch((e) => {
      read.settled = true
      if (read.finalSeen || !serverEmitsReleaseNotesStatus(e)) {
        removeReleaseNotesRead(read)
      }
      if (seq !== releaseNotesSeq) return
      const errorKind = readErrorKind(e, "release-notes")
      const message = errorNotice(e, "Could not load the release notes.")
      if (state.firstLoad === null || state.firstLoad.screen !== "whats_new") {
        if (errorKind === "missing") notifyInfo(message)
        else notifyError(message)
        return
      }
      setState({
        firstLoad: {
          ...state.firstLoad,
          loading: false,
          error: message,
          errorKind,
        },
      })
    })
}

/** Closes the first-load dialog; automatic launch screens are optimistically dismissed server-side. */
export function closeFirstLoad(): void {
  const open = state.firstLoad
  if (open === null) return
  if (!open.automatic) {
    setState({ firstLoad: null })
    // Re-check for a pending launch offer that arrived while this on-demand dialog was open.
    offerAutomaticFirstLoad(state.bootstrap?.pending_first_load ?? null)
    return
  }
  setState({ firstLoad: null, firstLoadDismissed: true })
  firstLoadApi.dismiss().catch((e) => {
    setState({ firstLoadDismissed: false })
    notifyError(
      errorText(e, "Could not record this screen as seen; it may appear again."),
    )
  })
}

/** A Preferences write: what dux took, or null once its refusal is told. */
function preferenceWrite(write: Promise<Taken>, fallback: string): Promise<Taken | null> {
  return write.then(
    (taken) => {
      tellUnrecorded(taken)
      return taken
    },
    (e: unknown) => {
      tellingFailedRecord(e)
      notifyError(errorText(e, fallback))
      return null
    },
  )
}

/** Persists instance title/favicon (reflected via bootstrap refetch). */
export function setInstanceIdentity(body: {
  title?: string
  favicon?: string
}): Promise<Taken | null> {
  return preferenceWrite(configApi.setInstanceIdentity(body), "Could not rename this instance.")
}

/** Persists `[ui]` and `[capabilities]` settings. */
export function saveSettings(
  patch: Parameters<typeof configApi.patchSettings>[0],
): Promise<Taken | null> {
  return preferenceWrite(configApi.patchSettings(patch), "Could not save settings.")
}

/** Flips the GitHub integration, whose write also drives dux's pull request sync. */
export function toggleGithubIntegration(): Promise<Taken | null> {
  return preferenceWrite(configApi.toggleGithubIntegration(), "Could not toggle GitHub integration.")
}

/** Recreates a managed agent's missing working copy and optionally restarts its running tabs. */
export function recreateWorkingCopy(
  sessionId: string,
  restartTabs: boolean,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(
    sessionsApi.recreateWorkingCopy(sessionId, restartTabs, accepted).then(tellAccepted),
    (e) => {
      tellingFailedRecord(e)
      notifyError(errorNotice(e, "Could not recreate the working copy."))
    },
  )
}

/** Detaches an agent by stopping its provider processes (`force` skips the shutdown grace). */
export function killSessionPty(
  sessionId: string,
  force = false,
  accepted: readonly string[] | null = null,
): Promise<ConfirmAnswer> {
  return confirmedChange(
    sessionsApi.kill(sessionId, force, accepted).then(tellAccepted),
    force ? "force stop the agent" : "detach the agent",
    { session: agentNamed(sessionId) },
  )
}

/** What a confirmed change came to, for the dialog that asked for it: `went`
 * when dux did it or took it to run on, `gone` when dux no longer knows what
 * the dialog is about, `attached` when it names who it would cut off, and
 * `refused` for every other answer. `message` is dux's sentence, or the app's
 * own when dux gave none; a `gone` one is raised as a notice, and is null when
 * the app found the target gone before asking. `notice` is how to raise a
 * refusal for a person who left the dialog before the answer came, or null
 * when the answer opened a prompt of its own. A create's `made` says what dux
 * did, raised as a notice for a person who left the dialog first; `unanswered`
 * is a request the app stopped waiting for, whose notice is already raised,
 * and `later` is dux's answer when it comes, which raises its own notice. */
export type ConfirmAnswer =
  | { kind: "went"; made?: Notice }
  | { kind: "unanswered"; later: Promise<ConfirmAnswer> }
  | { kind: "gone"; message: Notice | null }
  | { kind: "attached"; blockers: AttachedBlocker[]; message: Notice }
  | { kind: "refused"; message: Notice; notice: "error" | "warning" | null; retryable?: boolean }

/** The things a dialog's change is about, each by the subject dux names when
 * it no longer knows it, named as the start of a sentence ("The tab `Claude`")
 * from the workspace as it is when the request is sent: by the time dux says
 * a thing is gone, the workspace it pushed has usually dropped it. */
type GoneTargets = Partial<Record<Subject, Prose>>

/** `what` is the change as a verb phrase ("stop the tab"). */
function confirmedChange(
  request: Promise<unknown>,
  what: string,
  targets: GoneTargets,
): Promise<ConfirmAnswer> {
  return request.then(
    (): ConfirmAnswer => ({ kind: "went" }),
    (e: unknown): ConfirmAnswer => refusedChange(e, what, targets),
  )
}

/** What a change dux did not take came to, for the dialog that asked for it. */
function refusedChange(e: unknown, what: string, targets: GoneTargets): ConfirmAnswer {
  tellingFailedRecord(e)
  if (e instanceof AttachedError) {
    return { kind: "attached", blockers: e.blockers, message: confirmSentence(e, what) }
  }
  const gone = goneTarget(e, targets)
  if (gone !== null) return { kind: "gone", message: goneSentence(gone) }
  return {
    kind: "refused",
    message: confirmSentence(e, what),
    notice: mayHaveBeenMade(e) ? "warning" : "error",
  }
}

/** The target dux answered it no longer knows, or null. */
function goneTarget(e: unknown, targets: GoneTargets): Prose | null {
  if (!(e instanceof ReplyError) || e.reason !== "unknown" || e.subject === null) return null
  return targets[e.subject] ?? null
}

function goneSentence(target: Prose): Prose {
  return prose`${target} no longer exists, so nothing was done.`
}

function agentNamed(sessionId: string): Prose {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  return session ? prose`The agent ${chip(sessionLabel(session))}` : prose`The agent`
}

function projectNamed(projectId: string): Prose {
  const project = state.spine?.projects.find((p) => p.id === projectId)
  return project ? prose`The project ${chip(project.name)}` : prose`The project`
}

function tabNamed(sessionId: string, tabId: string): Prose {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  const label = tabProseLabel(session?.tabs ?? [], tabId, session?.closing_tabs)
  return label === undefined ? prose`The tab` : prose`The tab ${chip(label)}`
}

function terminalNamed(terminalId: string): Prose {
  const terminals = state.spine?.terminals ?? []
  const terminal = terminals.find((t) => t.id === terminalId)
  if (terminal === undefined) return prose`The terminal`
  // A terminal's own name says it is a terminal; the program it runs does not.
  const title = terminalTitle(terminal, terminals)
  return title === terminal.label ? prose`${chip(title)}` : prose`The terminal ${chip(title)}`
}

function terminalRowNamed(rowId: string): Prose {
  const first = state.spine?.terminals.find((t) => t.row?.id === rowId)
  return first === undefined ? prose`The terminal` : terminalNamed(first.id)
}

/** True when the request never reached dux, or reached it and was refused at
 * the sign-in gate: either way nothing changed, and the error says why. */
function neverSent(e: unknown): e is Error {
  return isAuthInterruption(e)
}

// A rejection that is no reply error, and was not stopped before dux, was never answered.
function mayHaveBeenMade(e: unknown): boolean {
  if (e instanceof ReplyError) return e.unsure
  return !(e instanceof AttachedError) && !neverSent(e)
}

/** dux's sentence for a change it did not make, or a full sentence of the
 * app's own that says what was not done and what to do next. */
function confirmSentence(e: unknown, what: string): Notice {
  const said = e instanceof ReplyError || e instanceof AttachedReplyError ? spoken(e.said) : null
  if (e instanceof AttachedReplyError && said !== null) return said
  if (e instanceof AttachedError) return e.message
  if (e instanceof ReplyError && said !== null) return said
  if (neverSent(e)) return e.message
  if (!mayHaveBeenMade(e)) return `dux did not ${what} and did not say why. Try again.`
  return `dux did not answer, so it is not known whether it could ${what}. Look before trying again.`
}

// Resolves attached blockers on `AttachedError`, or null after invoking `onError` on any other error.
function guardedChange(
  request: Promise<unknown>,
  onError: (e: unknown) => void,
): Promise<AttachedBlocker[] | null> {
  return request.then(
    () => null,
    (e) => {
      if (e instanceof AttachedError) return e.blockers
      onError(e)
      return null
    },
  )
}

// Monotonic open counter so stale `readRawConfig` replies from earlier opens are dropped.
let configEditorEpoch = 0

export function openConfigEditor(): void {
  const epoch = ++configEditorEpoch
  setState({
    configEditorOpen: true,
    configEditorLoading: true,
    configEditorError: null,
    configEditorContent: "",
    configEditorToken: null,
    configEditorConflict: null,
    configEditorSaving: false,
  })
  configApi
    .readRawConfig()
    .then(({ content, token }) => {
      if (configEditorEpoch !== epoch) return
      setState({
        configEditorContent: content,
        configEditorToken: token,
        configEditorLoading: false,
      })
    })
    .catch((e) => {
      if (configEditorEpoch !== epoch) return
      setState({
        configEditorLoading: false,
        configEditorError: errorNotice(e, "Could not read config.toml."),
      })
    })
}

export function closeConfigEditor(): void {
  configEditorEpoch++
  setState({
    configEditorOpen: false,
    configEditorContent: "",
    configEditorLoading: false,
    configEditorError: null,
    configEditorToken: null,
    configEditorConflict: null,
    configEditorSaving: false,
  })
}

export function dismissConfigEditorConflict(): void {
  setState({ configEditorConflict: null })
}

const CONFIG_EDITOR_SAVED = "Saved config.toml. Run “Reload config” to apply it."

const CONFIG_EDITOR_LEFT_CHANGED = prose`${chip("config.toml")} changed on disk after its editor read it, so your edits were not saved. Open the config editor to edit the file as it is now.`

/** Writes `config.toml` without reloading it, one write at a time;
 * validation and conflict errors stay inline in the modal. The answer to a
 * write whose editor was closed or opened again meanwhile is a notice. */
export function saveConfigEditor(content: string): void {
  if (state.configEditorSaving) return
  const epoch = configEditorEpoch
  setState({ configEditorError: null, configEditorConflict: null, configEditorSaving: true })
  configApi
    .writeRawConfig(content, state.configEditorToken ?? "")
    .then(() => {
      if (configEditorEpoch === epoch) closeConfigEditor()
      notifySuccess(CONFIG_EDITOR_SAVED)
    })
    .catch((e) => {
      const conflict = e instanceof ConfigChangedError
      if (configEditorEpoch !== epoch) {
        if (conflict) notifyWarning(CONFIG_EDITOR_LEFT_CHANGED)
        else notifyError(errorNotice(e, "Could not save config.toml."))
        return
      }
      if (conflict) {
        setState({ configEditorConflict: e.message, configEditorSaving: false })
        return
      }
      setState({
        configEditorError: errorNotice(e, "Could not save config.toml."),
        configEditorSaving: false,
      })
    })
}
